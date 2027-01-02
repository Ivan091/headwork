# Zellij, the terminal host for Windows and macOS

`crates/adapters/src/host/zellij.rs` drives [Zellij](https://zellij.dev) (checked against 0.46.1 on Windows 11) through
its command line. Select it with `[machine] host = "zellij"`; `host_bin` overrides the program, else `zellij` on `PATH`,
else `%LOCALAPPDATA%/Zellij/zellij.exe` (Windows) or `/opt/homebrew/bin/zellij`, `/usr/local/bin/zellij` (macOS). It
works from a plain shell outside any session: every call addresses a session with `zellij -s <session> ...`.
`[V]` marks what was run live on this machine (sessions `hw-zellij-probe*` and, in the trial of 2026-12, `hw-trial-*`, all
killed and deleted afterwards).

## Model

With `[machine] zellij_sessions = "task"` (the default) one Zellij session is one headwork workspace. With
`zellij_sessions = "project"` a lead's or a task's workspace is a tab of one session per project, named after the
project; the desk and the consoles share the session `headwork-control` (see "Tabs"). With `zellij_sessions = "one"` all of
them are tabs of the one session `headwork-all` (see "One session"). Zellij panes are headwork's panes and
surfaces (a pane never holds several tabs of its own, except a stack, below). Ids: a workspace is the session name
(letters, digits, `-`, `_`; anything else in a title becomes `-`) or, for a tab, `<session>#<tab_id>` with Zellij's
stable tab id; pane = surface = agent = `<session>:<n>` where `n` is the number of `terminal_<n>`, in either mode. An id
without `#` always names a whole session, so sessions recorded before the key changed keep working and switching it
needs no park. Pane numbers grow within a session and are not reused.

## Trait methods

| Trait method | Zellij | Notes |
|---|---|---|
| `ping` | `zellij --version` **[V]** | Zellij has no always-on server; failing to run it is `NotRunning` |
| `workspaces` | `list-sessions -n` **[V]**; with project sessions also `action list-tabs -j` per session **[V]** | lines marked `EXITED` are ignored; "No active zellij sessions found." (exit 1) is an empty list; with project sessions every session is listed whole and with each tab (`<session>#<tab_id>`, titled with the tab name less ` · needs you`) |
| `ensure_workspace` | live session of that name that holds a terminal pane (`list-panes`, see "Tabs"; one listed without any for 5 s is ended), else (see "Administrator consoles"; after `delete-session <name>` when an `EXITED` one of that name exists **[V]**) `attach -b <name>` in `cwd` with a cleaned environment, the server outside the caller's Job Object **[V]** | then waits for the first pane, and closes the floating first-run `about` plugin pane, which makes every split fail with "Cannot split a pane while floating panes are visible" **[V]** |
| `workspace_exists` | `list-sessions -n`, and `action list-tabs -j` for a tab id, whatever `zellij_sessions` says | so tabs recorded under `"project"` are found after a switch back to `"task"` |
| `ensure_control_tab` | with project sessions: the tab of that title in `headwork-control`, as `ensure_workspace_in`; else `ensure_workspace` of the role's workspace | desk and consoles |
| `end_control_sessions` | `list-sessions -n`, then `kill-session` and `delete-session` for each of `headwork-control` (project sessions only) and the sessions of the workspace names the caller passes (`headwork desk`, `headwork console`) that is live or `EXITED`; returns the names ended; a failure on one is reported after the others were tried, naming those ended | `headwork control restart` only; task and project sessions are never named; "not found" is ignored; tests `the_control_sessions_and_the_older_desk_and_console_sessions_are_ended_and_nothing_else`, `no_control_session_means_nothing_to_end`. Other hosts end nothing |
| `ensure_workspace_in` | with project sessions and a group: the tab of that title in the group's session when it holds a terminal pane (else it is closed), else a new one (see "Tabs") **[V]** | without either, `ensure_workspace` |
| `spawn` | `-s S run --close-on-exit --no-focus --cwd D --name LABEL [...] -- argv` prints `terminal_<n>` **[V]** | the program runs directly, no shell |
| `spawn` `Target::Tab` | plain `run` **[V]**; `run --tab-id T` into a tab workspace **[V]** | Zellij picks the biggest free area of the session's active tab, or of tab `T` |
| `spawn` `Pane{replace_tab:false}` | `run --stacked` with `ZELLIJ_PANE_ID=<n>` **[V]** | lands in the pane's rectangle |
| `spawn` `Pane{replace_tab:true}` | `run --in-place --close-replaced-pane` with `ZELLIJ_PANE_ID=<n>` **[V]** | the new pane takes the old pane's place, the old one is closed |
| `layout` | `action list-panes --json --all`, geometry of terminal, non-floating panes **[V]**, only those of tab `T` for a tab workspace **[V]** | see "Layout" |
| `split` | first pane of the layout of the tab that holds `beside`: `run --direction down/right --cwd <its cwd> -- <shell>` with `ZELLIJ_PANE_ID` **[V]** | the shell is Git Bash on Windows, `bash` elsewhere |
| `split_pane` | the same, direction right **[V]** | |
| `close_pane`, `close_surface`, `kill_agent` | `action close-pane --pane-id terminal_<n>` **[V]** | closing an unknown pane exits 0; a session already gone is tolerated |
| `end_own_session` | `list-sessions -n`, then `kill-session` and `delete-session` for the host's own session when it is live or `EXITED` **[V]** | only a host kept to one session (an eval home) has one; `close_workspace` keeps that session, since it is shared by every tab; returns whether nothing was left, so the caller repeats it |
| `close_workspace` | `kill-session`, then `delete-session` **[V]**; a tab workspace: `action close-tab-by-id T` **[V]** | "not found" is ignored; the labels folder of a whole session is removed, a closed tab's labels are pruned by `panes`; a session whose last tab closes ends by itself **[V]**. With `zellij_sessions = "project"` a bare id that names a project's session or `headwork-control` closes nothing: the session holds other tasks' tabs, so a note and the event `host-shared-session-kept` say so; only a task's own fallback session is killed. A bare session that lists more than one tab is kept too, so a project missing from the config is safe; the caller then closes only its surface. A fresh project session whose first tab cannot be renamed closes only that tab (#816). Under a test runner the CLI refuses every session-changing command on a session not named `hw-test-*` (`docs/internals.md`, "The test guard") |
| `panes` | `list-panes` of every live session | see "Labels" |
| `surfaces` | the session's non-plugin pane ids, only those of tab `T` for a tab workspace **[V]** | |
| `surface_states` | `list-panes` attention **[V]** | see "States" |
| `read_screen` | `list-panes`, then `action dump-screen --pane-id` (the viewport) **[V]** | see "Screen" |
| `send_text` | `action write-chars --pane-id P -- <text>` **[V]** | the `--` lets text start with `-`; reaches Claude's input line **[V]** |
| `send_key` | `send-keys Enter`, `send-keys Esc`, `send-keys "Ctrl c"` **[V]**; a char as text **[V]** | Enter submits Claude's prompt, Esc interrupts its turn, `1` picks an `AskUserQuestion` option **[V]** |
| `rename_surface` | `action rename-pane --pane-id` **[V]** | a missing pane exits 0 |
| `show_blocked` | rename to `<title> · needs you: <question> (1 … · 2 …)` **[V]**, with project sessions also `action rename-tab-by-id T "<tab> · needs you"` **[V]**, then `prompt notify` | see "Blocked state" |
| `clear_blocked` | strips the ` · needs you: ` suffix from the current title **[V]**, and ` · needs you` from the tab name **[V]** once no other pane of the tab carries the mark | the tab renames are best effort |
| `notify` | `prompt notify` in the first terminal pane of every live session that has a client attached (`action list-clients`) **[V]** | no session, or no client attached to any session: an error, since nobody could see it (see "Blocked state") |

## Environment

`zellij attach -b` starts the server, and the server and every pane inherit the environment of the process that created
it **[V]**; `zellij run` does not pass the caller's environment to its pane. So the creating process's variables must not
leak into every later pane: `ensure_workspace` removes every variable starting with `CLAUDE`, `ZELLIJ`,
`CMUX_`, and `HEADWORK_` except `HEADWORK_HOME` (`zellij::variables_to_drop`). Every other call removes `ZELLIJ`,
`ZELLIJ_SESSION_NAME` and `ZELLIJ_PANE_ID` from the child's environment (headwork may itself run in a Zellij pane) and sets
`ZELLIJ_PANE_ID` only to aim `run` and `prompt notify` at one pane.

Every Zellij CLI call sets `MSYS2_ARG_CONV_EXCL=*` so Git Bash passes its arguments (`run -- /s/...`) unconverted, but a call that
may start the server (`attach -b`, the hidden client) removes it, so no pane inherits it and native tools keep MSYS path
conversion. The launcher (`headwork launch`) and the job runner remove it as well, which covers servers that already carry it.

A server started by a process without a terminal (the tick under launchd) would give its panes no `TERM`, and Zellij does not
set one, so Claude would render without color. The calls that may start the server (`Cli::server_command`) therefore set
`TERM=xterm-256color`, `COLORTERM=truecolor` and, when neither `LANG` nor `LC_ALL` is set, `LANG` (`en_US.UTF-8` on macOS,
`C.UTF-8` elsewhere) on Unix machines, each only when the creating process has no non-empty value of its own
(`zellij::terminal_defaults`); a value that is present is never overridden, and Windows is left alone. Servers that are
already running keep their old environment until their session restarts.

Panes get `ZELLIJ=0`, `ZELLIJ_SESSION_NAME` and `ZELLIJ_PANE_ID` (a bare number). The surface a program runs in is
therefore `<ZELLIJ_SESSION_NAME>:<ZELLIJ_PANE_ID>` (`HostKind::surface_from_env`); the three variables are in
`resume::SURFACE_VARS`, so detached children (park, restart, resume, close) do not inherit a surface.

`ZELLIJ_PANE_ID` is how a command is aimed at one pane: `zellij run` has no pane option, and neither `action
focus-pane-id` nor the variable aims `action new-pane` (it splits the pane the session considers focused) **[V]**, which is
why `split` uses `run` rather than `new-pane`.

## Links

Zellij's own terminal opens a link on click only when it is an OSC 8 hyperlink (`terminal { open_links true }`, `file:` URLs
allowed); it does not detect URLs in plain text, so bare `file:///...` text and plain Windows paths do not open. Claude Code
does not know that terminal and prints plain text, unless `FORCE_HYPERLINK=1` is in its environment: then it wraps
`<file:///...>` autolinks and `[name](file:///...)` links in OSC 8. Bare `file:///...` text is never linked.

headwork sets `FORCE_HYPERLINK=1` on every `claude` it starts (workers, leads, parts, desk, console, explorer), unless its own
environment already sets the variable (`headwork_adapters::runtime::force_hyperlink`). The worker rules ask workers to name
files in the two linking forms. A running session gets links after its next park and resume or restart.

headwork's own commands write the OSC 8 link themselves (`headwork::link`) on these lines: the file `headwork snapshot` wrote,
the results folder and the stored baseline of `headwork eval`, and the log of a `headwork restart` or `headwork control --restart`, `--close` or `restart` that goes on detached. They
do it on a terminal, and when `FORCE_HYPERLINK` is set to anything but `0` or `false` (the case of a `!` command in Claude
Code, whose output is captured; Claude Code 2.1.358 passes the link through). Otherwise, and with `0`, they print the plain
path. `--json` output never carries escape codes, and the MCP `snapshot` tool names the file as `<file:///...>`. Whether a click
inside a Claude pane needs Shift is not yet observed; this page says so once it is.

## Screen

`dump-screen` prints a soft-wrapped line as one line, and Claude Code fills its rows to the last column, so the rule above
the input line, the input line and the status line come out glued into one or two lines **[V]**. Read that way an idle
Claude pane classified as `Absent` (the rule hid the `❯` line) or as a `Draft` holding an old prompt of the transcript,
so a PR comment line or a nudge would never be typed. `read_screen` therefore cuts every printed line into rows of
`pane_content_columns` cells (`zellij::screen_rows`; two cells for a wide character such as an emoji, none for a
combining one, as Zellij counts them) and takes the cursor from `cursor_coordinates_in_pane`, which counts from the pane's
frame: the row is `y - (pane_content_y - pane_y)`, the cell `x - (pane_content_x - pane_x)` **[V]**. It reads the viewport,
not the scrollback, because only there does the cursor fall on a known row; the dump leaves out trailing blank rows. With
both, an idle pane reads `Idle` (also with a dim suggestion after `❯`), a typed line `Draft`, a running turn `Busy`
**[V]**, at 25, 50 and 100 columns.

## Tabs

`[machine] zellij_sessions = "project"` (opt-in; `"task"`, one session per workspace, is the default) puts each project's
leads and tasks in one session named after the project, one tab each, titled with what `place::workspace_title` names:
the task's shown name (`title::shown_of`: the item's number and title, such as `1176 Enforce six ready guard rules`, or
the slug with no item, `docs/decisions/2027-01-02-readable-session-names.md`) for a lead and in `[layout] mode =
"workspaces"`, else the project's (so in `panes` and `tabs` mode the project's tasks share the one tab named after the
project). With `zellij_sessions = "task"` the title names a Zellij session, so it stays the slug. A tab or session is
looked up by the shown name, the older `<project>/<slug>` or slug, and the full task name, so a session started before a
naming change opens no second tab. `place::workspace_for` passes the project as the group of
`TerminalHost::ensure_workspace_in`; the desk and every console call `TerminalHost::ensure_control_tab`, which puts each in one shared session
`headwork-control` as a tab titled with its name (`desk`, `console`, `console-2`, ...), touched like any new session; closing
one closes only its tab, and a blocked mark or notify reaches its tab by the tab id kept as the session's workspace. Without
`"project"` (and on other hosts) they keep the workspaces `headwork desk` and `headwork console`. Sessions `headwork-desk`
and `headwork-console` left by an older version stay as they are and end when their last pane does; new opens go to
`headwork-control`, so no migration note is needed. `headwork control restart` ends all three sessions and opens every desk and console again in `headwork-control`, so the old ones move over; `desk --restart`, `desk --close` and the console's give one tab a new life or end it (`docs/operations.md`, "The desk"). `headwork control` makes the calling terminal a client of `headwork-control` (`zellij attach headwork-control`, in the foreground, through `TerminalHost::attach_terminal`) when `ZELLIJ` is unset and the host keeps project sessions (`TerminalHost::control_session`); inside Zellij it only names the session, and `--no-attach` or `--json` skip it (`docs/operations.md`, "Control"). A lead's parts and helpers open as panes in the lead's tab, and a lead's release closes its tab. Checked on Zellij 0.46.1,
Windows:

| Fact | Checked |
|---|---|
| `zellij -s S action new-tab [-n N] [--cwd D] [--no-focus] [-- argv]` prints the new tab's id | **[V]** |
| With no client attached `new-tab` prints an id and exits 0 but makes nothing; with a client it makes the tab, which outlives the client | **[V]** |
| `zellij attach S` started with `CREATE_NO_WINDOW` (a hidden console) and null standard handles is a client: `action list-clients` lists it within about half a second, `new-tab` works, and ending the process leaves no client | **[V]** |
| `zellij watch`, `events` and `subscribe` do not count as clients | **[V]** |
| With no client: `run --tab-id T` lands in tab `T`; `rename-tab-by-id T NAME` and `close-tab-by-id T` work | **[V]** |
| `close-pane` on a tab's only pane closes the tab; closing a session's last tab ends the session | **[V]** |
| A tab whose last program ends by itself with no client attached often stays with only its bar plugins: the session stays live, `list-tabs` lists the tab, `run --tab-id T` exits 2 with `No room for a new pane`; `close-tab-by-id T` closes it, and the session with it when it was the only tab (Zellij 0.46.2, Windows) | **[V]** |
| `action list-tabs -j` gives each tab's stable `tab_id`, `position`, `name`, `active`, sizes and `attention`; `list-panes --json --all` gives each pane's `tab_id` | **[V]** |
| `prompt notify` aimed at a pane of a background tab exits 0 with a client attached; with none, exit 2 as before | **[V]** |
| `action override-layout` replaces the session's tabs and kills panes, so it is never used to add one | **[V]** |

`ensure_workspace_in(Some(project), title, cwd)`:

1. `ensure_workspace(project)`: the project's session, live with a terminal pane, or made fresh (an `EXITED` one is
   deleted first, as in "Session server lifetime and resurrection"; a live one listed without any terminal pane for 5 s
   is killed and deleted, with a note, and its places are forgotten like an `EXITED` one's).
2. A fresh session: its first tab is renamed to `title` and returned as fresh, so its shell is replaced in place.
3. Else a tab whose name, less ` · needs you`, is `title` is reused when it holds a terminal pane. One listed without any
   for 5 s is closed (`close-tab-by-id`), with a note, and step 4 makes it again; a session that ended with it is made
   again from step 1. In both looks a listing that fails or is late closes nothing, and the session or tab is reused.
4. Else `new-tab --name title --cwd cwd --no-focus`, returned as fresh (a fresh session whose first tab cannot be renamed
   is closed first, so no stray session stays). With no client attached it runs under a hidden
   client (`Runner::hidden_client`: on Windows `zellij attach <project>` with `CREATE_NO_WINDOW`, also outside the caller's
   Job Object; elsewhere the same attach under a pty of 500 by 200, as the touch uses, whose output is read and cursor
   queries answered), waited for in `list-clients` for at most 5 s (15 s while the answers are late) and ended once the tab is there. The printed id must then be in
   `list-tabs`, else a tab of that title is looked for; one retry, never after a late answer (see "Late answers"), then
5. the fallback: a session of its own named after `title` (today's path), with a note (`take_notes`, stored as
   `host-session-reset`). The desk and the console take the same path through `ensure_control_tab` (session
   `headwork-control`); `console::open` drains the note into the event log like a task's open does. On macOS the hidden
   client runs under a pty, so a fallback happens only when the client does not attach.

Live check (`zellij_probe ensure-in`, sessions `hw-proj`, killed and deleted afterwards) **[V]**: two task tabs made with no
client attached (about one second each), the first tab of the fresh session renamed, the second ensure of a title reusing
its tab, a shell replaced in place in each tab and a `Target::Tab` pane landing in tab 1, `layout` and `surfaces` of each
tab showing only its own panes, the blocked tab renamed `beta · needs you` and back, both tabs closed by id and the session
gone with its last tab, and no client left behind.

## Late answers

Zellij waits one second for an action (`zellij-server/src/route.rs`, a private constant in 0.46.2; no setting changes it). On a
busy machine it then exits 2 with `Action <name> did not complete within 1s, its outcome is unknown`, still carries the
action out later and never reports the new id. `list-panes` and `list-tabs` answer `Timeout listing panes` and `Timeout listing
tabs`, and a listing once printed nothing at all. headwork takes these, a call that ran for 60 s, and an empty listing of a
session that is still listed as one kind of error, `HostError::TimedOut` (`is_timeout`), which is never a failure:

- **A question is asked again**, with pauses that grow from 0.2 s to 2 s, for at most 15 s in all (`zellij::LATE_WAIT`). A hook asks
  once (`ops::host_for_hook`), since Claude Code ends it after 15 s.
- **A command that makes something is sent once.** After a late `run` the pane is looked for by its label for 15 s: the newest
  one of that title that runs the arguments of this start and has no label file yet. After a late `new-tab` the tab is looked for by its
  title, with the hidden client kept until then, and no second `new-tab` is sent. What is found is used as if Zellij had named it.
- **No other session is opened** because of a late answer, whatever `zellij_sessions` says (`HostError::forbids_fallback`): the new
  one would answer late too. Every other error of a tab keeps the fallback.
- When the 15 s are over, a start stays `unconfirmed` and the tick decides by the session alone (`docs/internals.md`).

The host waits by a `Clock`, so the tests in `crates/adapters/tests/zellij/late.rs` do not sleep.

## One session

`[machine] zellij_sessions = "one"` (opt-in) puts every project's leads and tasks, the desk and the consoles into the session
`headwork-all`, one tab each (not `headwork`, which is a project session of the old layout). If this one session ends, the
desk and every worker end with it.

- A task's tab is its shown name alone when it is an item's (`1176 Enforce six ready guard rules`; item ids are global),
  `<project>/<title>` for any other title, or `<project>` when the title is the project's name; the desk's and the consoles' tabs
  carry their title alone. A tab is looked up by its full name, so equal slugs of two projects get two tabs.
  `workspaces` returns the titles without the `<project>/` prefix, which `ops/place.rs` compares with task names.
- A tab that cannot be made falls back to a session of its own, as with project sessions; a late answer never does.
- `headwork-all` is shared under every setting: a bare close never ends it, and ids recorded under another mode keep working.
- `control_session` is `headwork-all`, so `headwork control` attaches there. `end_control_sessions` never sends
  `kill-session` or `delete-session` for it: it ends only an old `headwork-control`, `headwork-desk` and
  `headwork-console`. A restarted desk or console closes its pane through the normal end path; a tab that stays (the sidebar
  pane alone, before its permission is granted) holds no terminal pane, so the next open closes it and makes it again, and
  a `headwork-all` with no terminal pane in any tab is ended and made again (see "Tabs").

## Sidebar

`[machine] zellij_sidebar = true` (opt-in, any `zellij_sessions`) gives the sessions headwork creates the
[zj-radar](https://github.com/marktoda/zj-radar) v0.12.0 sidebar and sends it each session's state. `headwork sidebar
install` downloads `zj_radar.wasm` (SHA-256 pinned in `ops/sidebar.rs`; a wrong one writes nothing) to `<home>/zellij/`
beside the layout `sidebar.kdl`: the sidebar on the left in a bordered pane 23% wide (49 columns on a 213-column
terminal, where all 40 characters zj-radar keeps of a tab name fit; a narrower terminal cuts more; a fixed 50 left no
room in a session with no client, which was then never made), the status bar without a border, no tab bar, `session_tree
"false"`, `naming "off"` (else the plugin renames tabs, and headwork finds tabs by name), `notify "false"`, `density
"comfortable"`, `header "false"`, `ledger "false"` and `glyphs "nerd"`. The header is off because its rule draws a diamond that moves while a
tab works, and the plugin can only remove the whole header (title, tab count, needs-you count and rule) with it. The ledger is off so that the sidebar shows only live tabs, without the `─ earlier ─` list of recent
completions at the bottom (display only: the plugin still records them). The
Nerd Font icons are on because the plain Claude mark is missing from some fonts and then shows as a green emoji box; so
the terminal needs a [Nerd Font](https://www.nerdfonts.com), without which the icons are empty boxes. The default density `cards` paints its own panel, bluish when the panes report no colours, as they do on
Windows; `comfortable` keeps the terminal's background. It never writes Zellij's `permissions.kdl`: grant once in the
sidebar (Alt+h, then y). `doctor` `zellij-sidebar` checks the plugin, the layout and that each headwork session has the
sidebar pane; a session made before has none until it is restarted. Only `sidebar install` writes the layout, not
`headwork update`, so rerun it after the layout changes; sessions made before keep their old one. Tabs opened before the
permission grant can go on saying "needs permission"; reload them with `zellij -s <session> action
start-or-reload-plugin -c session_tree=false,naming=off,notify=false,density=comfortable,header=false,ledger=false,glyphs=nerd
file:<home>/zellij/zj_radar.wasm` (`doctor` `zellij-sidebar` does not see this state).

`session_tree` stays off, so with `zellij_sessions = "project"` the sidebar lists only its own session's tabs; only `"one"`
shows everything in one place (`docs/decisions/2026-12-24-one-session-with-sidebar.md`).

- **Creation.** A session is created by `zellij attach -c <session> options --default-layout <file>` under a hidden client
  (Windows `CREATE_NO_WINDOW`, outside the caller's Job Object; elsewhere the pty), which ends once the first pane is there.
  Live check 2026-12-24 **[V]**: a session made by `attach -b` leaves the plugin at "needs permission" for good; the client way
  works, also when the client ends at once. With a file missing the session is made as before, with a note.
- **States.** `zellij -s <session> pipe --name zj_radar.status.v1 -- <json>` with `status` `running`, `pending` (an ask or
  awaited input, with the question), `done` or `idle`, the second line as `task` and the project as `repo`; `msg` and
  `task` are cut to 60 characters. A pipe can block for over 30 s though the message is delivered **[V]**, so it is killed after
  2 s and counts as sent. Hooks send on a prompt, an ask opened or answered, `await_input`, a stop and a session end; sending
  never fails or changes a hook, a tick or an ask.
- **Two lines.** The first is the tab's name, the shown name. The second is `task` (`core::sidebar`, at most 40
  characters, from stored facts): `<project> · analysis`; `<project> · building`, with ` · epic <n>` for an epic's child;
  `<project> · PR <n> open`; `<project> · review round <r> · PR <n>` while a review runs, also on the reviewer's row;
  `<project> · fixing review · PR <n>` once the findings are delivered; `<project> · merged · PR <n>`; `<project> · part
  <part>` for another part. The desk and the consoles keep their title. zj-radar draws it on the pane row, 40 columns (38
  when the session waits for the user), keeps the old text when a new one is empty and clears it on `idle`, so an idle
  session has no second line. It draws neither `repo` nor `branch`. `analysis` (and the `a` before the item number) is a task of kind `explore` that is its item's
  analyzer or whose item belongs to no epic; any other task on an epic's child shows as a build.
- **Changed lines.** A stage can change with no hook (a merge the tick sees, a review round), so the line last sent is kept
  in `<home>/zellij/lines/<session>` and the tick's `sidebar` stage sends a session again when it differs. A tick with no
  change makes no call.
- **Waiting for background work.** A finished turn with work still open is not sent as `done`. Order: `pending`, then a
  `running` turn, then waiting, then `done`, then `idle`. Work counts when `Store::background_open` still lists it (background
  `Bash`, `Monitor`, `Agent`, `Workflow`; the judgement the Stop rule uses) and it is younger than 2 hours, or when a job of
  the session's task is running (no age limit). The age limit is for work that never ends, such as a dev server; a longer
  run belongs in `job_start`. The payload is `status` `running` with `tasks` `{"snapshot": true, "items": [...]}`, each item
  `holds: true`, at most 16, ids cut to 32 and labels to 64 characters; a label is the call's description or the job's
  label, else `background command`, `monitor`, `background agent` or `workflow`, never a command line. `source` is `server`
  instead of `claude`: the pane row shows a steady hourglass with a line for each task, and the tab row a steady yellow `▸`
  where a working session spins (the plugin has no other way to tell them apart there). The pane's robot mark reads `❯`
  meanwhile, and a tab that also holds a working pane spins.
- **Ended work.** The plugin keeps a task line after a snapshot without it, and only `idle` drops it. So the ids shown
  waiting are kept in `<home>/zellij/waiting/<session>`, and an `idle` state goes first when one of them is gone. Work can
  end with no hook (a job's process, the age limit, a gone session), so the tick's `sidebar` stage sends such a session
  again when its ids changed.
- **Re-send.** States sent while no client is attached are lost **[V]**. The tick's `sidebar` stage (fast pass) lists the
  clients of the sessions that hold live headwork sessions, and when one is new sends every live state again; the clients seen
  are in `<home>/zellij/clients.json`.
- In a session that has the sidebar pane, `show_blocked` does not add ` · needs you` to the tab name (the sidebar marks
  the pane); the pane title and the notice stay. A session without that pane keeps the mark, sidebar configured or not.
- **Known limit.** The plugin reads program names as Unix paths, so a plain Git Bash pane on Windows counts as a running command
  and its tab keeps spinning **[V]**; none of its options reaches such a name. A worker's own row is right, and a worker tab
  has no shell unless the user opens one.
- Live run of this code on Windows, 2026-12-25 **[V]** (`zellij_probe --sidebar <layout> ...`, session `hw-side`, deleted
  afterwards): created in 2 s with the sidebar, the grant given with Alt+h and y, two tabs `me-sim/review` and
  `headwork/review`, the three states with the question, `layout`, `surfaces`, `split`, a pane replaced in place, a tab closed,
  and a finished worker still shown done after 20 s. Creation through the pty on macOS is not checked live.

## Labels

Zellij keeps one title per pane, and `rename_surface` overwrites it. The label a program was started with is written to
`<HEADWORK_HOME>/host/zellij/<session>/<n>.label` on spawn (`shell` for the panes `split` makes), read by `panes`, and
pruned there for panes no longer listed. One file per pane, so concurrent headwork processes never share a file. `panes`
lists panes with a label file or a command (`terminal_command`); the first shell of a session, which no one started, is
not listed. The label falls back to the title; `running` is `!exited`; `pid` and `started_ms` are not known.

## Layout

`list-panes` gives each pane's `pane_x`, `pane_y`, `pane_columns`, `pane_rows`. Panes in the same rectangle (Zellij
suppresses all but one when a pane is stacked, with or without a client attached **[V]**) and vertical runs of one-row
panes beside their expanded pane (a stack a user makes in the client) form one leaf with several surfaces; the leaf's pane is its first surface. The
panes are then cut by a full-height line (side by side) or a full-width line (down), recursively; the ratio comes from
the sizes. Without a clean cut they sit side by side in equal parts. A one-row pane that is really a split is
indistinguishable from a collapsed stack entry, and a stack's collapsed entries below the expanded one next to another
pane in the same column can be grouped with that pane; both are rare.

## States

`attention.status` of `list-panes` takes Idle, Working, Done, NeedsYou, Failed, Quiet and NewOutput (read from the binary
and `zellij.dev/documentation/inbox.html`). `NeedsYou` becomes `blocked`, `Working` becomes `working`, everything else
`idle`. Only panes with a command that have not exited are listed. The Claude session id is the token after
`--session-id` or `--resume` in `terminal_command` **[V]**. A blocked reason is the attention text, else its detail body,
title or kind.

A program reports its state with OSC 7501 (`ESC ] 7501 ; state=working ESC \`, `state=blocked:kind=question:msg=<base64>`):
printed from a pane, it reaches Zellij through the Windows console and shows as `Working` and as `NeedsYou` with the text
"has a question: ..." (source `ProgramStatus`), which the adapter reads as `working` and `blocked` with that reason
**[V]**. Claude Code (2.1.348) sends these only when the terminal answers its probe `ESC ] 7501 ; ? ESC \`, and Zellij
0.46.1 on Windows does not answer it, with or without a client attached, while it answers XTVERSION in the same pane
**[V]**; Claude's debug log says `programStatus=no (probe: no reply to OSC 7501 ; ?)`. So a Claude pane never shows
`Working` or `NeedsYou` here: through a turn, a 25-second tool call and an open `AskUserQuestion` it stayed `NewOutput`,
`Quiet` or `Idle` **[V]**. headwork does not depend on it: the session's state comes from its hooks, and of
`surface_states` only the session id is read (`place::busy_on_host`, the restart's restored panes).

## Session server lifetime and resurrection

`zellij attach -b` starts the server as a child of the process that ran it, and with `[layout] mode = "workspaces"` that is
whoever spawns a task: the tick, `headwork console`, a lead's `part_spawn`. Under `headwork launch` and the MCP server that
process sits in a kill-on-close Job Object (`proc::job_for`), so a server left in it would end every pane of the session
when its creator closed. On Windows `Cli::attach` therefore starts `attach -b` with `CREATE_BREAKAWAY_FROM_JOB` (the job
allows it), falling back to a plain start when the job forbids it, and still waits for the session. Verified: a session
created by a probe running in a kill-on-close job stayed, with its panes, after the job closed; with the flag removed it
was gone **[V]**. macOS has no job objects and keeps the plain start. On Windows the server would also hold the
caller's output pipes open; `headwork` keeps its standard handles from children at process start
(`std_handles::keep_from_children`, `docs/decisions/2026-12-25-std-handles-not-inherited.md`). See
`docs/decisions/2026-12-16-zellij-session-lifetime.md`.

A killed session stays listed as `EXITED` (once Zellij has serialized it, about a minute after it began) and `attach -b` on
that name resurrects it with its old panes. `ensure_workspace` runs `delete-session <name>` first when such a session
exists, removes the session's label files, and records a note (`TerminalHost::take_notes`) that `place::workspace_for`
stores as the event `host-session-reset` **[V]**: after kill and a new `ensure_workspace`, the session had no old pane.

## Administrator consoles

A session made by an elevated process has an elevated server. An ordinary process gets `cannot connect to the session:
Access is denied. (os error 5)` and "A session started from an administrator console can only be reached from another
administrator console." `list-sessions` shows such a session under its name or under its 12-digit socket id (both were seen
for one session on 0.46.2; why it changes is not known).

- **No new hidden session.** Before `ensure_workspace` creates a session, or deletes an `EXITED` one, it asks
  `Runner::would_hide_sessions`: on Windows, whether `%SystemRoot%\System32\whoami.exe /groups /fo csv /nh` shows the high or
  system integrity level and `EnableLUA` is not 0. If so it fails with `HostError::Elevated` and changes nothing. Using a
  session that exists and can be reached is allowed. When elevation cannot be read, nothing is refused.
- **No duplicate.** A refused access is `HostError::Unreachable`, and `project_tab_or_session` opens no fallback session on it.
  When the wanted name is not live, the sessions listed by an id are probed, and the name of each unreachable one is read
  from `%LOCALAPPDATA%/Zellij/cache/contract_version_1/session_info/<id>/session-metadata.kdl`, a Zellij internal file. A
  match stops the command; another or an unreadable name is noted and the session is made. Before a pane's
  task is declared lost (`ensure_not_lost`), an unreachable session of unknown name, or one sharing the pane's session name,
  counts as possibly holding it, even beside a reachable one of that name. Closing a pane (`ensure_reachable`) takes a
  reachable session's answer, and an absent one is possibly the unknown one. Opening a workspace counts only a name that
  matches. A probe
  that fails for another reason is `HostError::Unreadable`, not "not hidden", and so is a question that such a session under
  an id may answer: the session and its panes are unknown, listings
  over all sessions leave it out, and the tick reports it (`docs/internals.md`, "The tick loop").
- **Refused before anything changes.** A queued task stays queued and a parked or interrupted one stays as it is
  (`TerminalHost::check_can_open`); `headwork control restart` from an administrator console ends nothing, and neither it nor
  a restart of one desk or console ends anything while the session it would open in is hidden. From an administrator
  console one restarts only when that session is live and stays without its pane. A park goes on
  past a hidden session and reports it as that session's problem; the tick skips that task and goes on to the next.
- **The one session too.** With `zellij_sessions = "one"` the same rules hold for `headwork-all`, with the sidebar's layout or
  without, whether a task, the desk or a console asks: `check_can_open` and `ensure_workspace_in` take the session from the
  same place (`shared_tab`). While it is hidden no task, desk or console opens. An elevated `headwork control` does not
  attach to a session that is not live, since an attach resurrects an `EXITED` one.
- **One hidden session blinds nothing.** `panes`, `surface_states`, `notify` and `workspaces` leave it out, and a sidebar
  state for it is skipped. A question about
  that one session (`workspace_exists`, `surfaces`, `ensure_reachable`, a key, a screen, a close) answers `Unreachable`, so
  its workers are never taken for closed or lost.
- **Reported.** The tick keeps the finding `hidden-session:<name>` and tells the user once; `doctor` has the check
  `zellij-hidden`. Both name the command that ends the session (`docs/operations.md`, "A hidden Zellij session").

## Session lifetime on a switch away

Zellij 0.46 deletes a session that never had input from a client when the user leaves it through the session manager
(`Ctrl o w`, then another session); no setting turns it off (upstream #5879). Input from the command line
(`write-chars`, `rename-tab`) does not count, a plain detach (`Ctrl o d`) never deletes a session. headwork's task
sessions get no keypress, so without a fix the worker is ended and recorded `process-lost`.

The flag behind the deletion (`terminal_command_submitted`) is set only by an Enter (`\r`) a real client writes into a
focused terminal pane; `Ctrl o` and `Esc` do not set it (item 795), and it lives in the server, so the client may leave
at once. headwork therefore gives a session one Enter, once in its life (`docs/decisions/2026-12-19-touch-a-session-once.md`):
`Zellij::spawn`, `ensure_workspace` (new or reused session) and `ensure_workspace_in` call `touch`, which returns at once for a session with the marker `.entered`; otherwise it runs
`Runner::touch_client`: `zellij attach <session>` under a pty of 500x200 (`portable-pty`; no `ZELLIJ*` variables) that
answers the cursor query, waits until `list-clients` shows one client more than before, writes `\r`, ends the client and
waits for it to exit (at most `TOUCH_WAIT`, 8 s). A process touches a session at most once a second (`TOUCH_DEBOUNCE`),
so a burst of spawns costs one client. A successful touch writes the marker `.entered` in the session's label folder. The tick stage `session_touches` touches
every live session that has a label folder, no marker and no client attached, once, as a safety net; a new session
removes a stale marker (`docs/decisions/2026-12-17-terminal-replies-are-no-prompts.md`). Outcomes are events: `host-session-touched`,
`host-touch-failed`; a touch never fails a spawn. An Enter needs no mode switch, so `default_mode "locked"` is no
obstacle and there is no doctor check for it. The example `zellij_probe touch <session>` runs one touch by hand.

Stray DA1 probe: `zellij_probe stray <session> <surface> <touches>` (a disposable `hw-` session with a Claude in `<surface>`) touches the session that many times, 1.5 s apart, then reads the surface and exits non-zero when `61;6;7;21;22;23;24;28;32;42c` is on its screen. CI does not run it.
`docs/decisions/2026-12-16-zellij-enter-touch.md` holds the choice; the earlier probes are in
`docs/decisions/2026-12-16-zellij-untouched-sessions.md`. A lost worker whose session Zellij deleted says so in its recap
and in the event `host-session-deleted`.

## Blocked state

headwork adds the question to the pane title (`<label> · needs you: Red or blue? (1 Red · 2 Blue)`) and sends `prompt
notify "needs you: ..." --timeout 10s` **[V]**; Claude itself does not raise "Needs you" in Zellij's inbox on Windows (see
"States"). With no client attached `prompt notify` fails ("No user is attached to this session", exit 2): `show_blocked` ignores
that (the title carries the question), but `notify` reports it as an error, so the tick's push outbox keeps its cursor and
retries the line until a client is attached; with a client attached the notice reaches the client **[V]**. `notify` asks every live
session for its clients (`zellij -s <session> action list-clients`, which works from outside the session; header-only output
when none is attached, checked on 0.46.1 Windows **[V]**) and sends the notice to every session with at least one; a session
that goes away in between is skipped. A session that cannot be read or fails does not stop the others; when the notice was
delivered nowhere, the last such failure is returned instead of the no-client error above. Clients of `zellij web` are unchecked: whether they
appear in `list-clients` is not recorded yet. `clear_blocked` puts the label back **[V]**.
There are no clickable choices: the user types the key, which `send_key` can also send (`1` answered an
`AskUserQuestion` **[V]**).

## What a close ends

On Windows `action close-pane` ends what is attached to the pane's console: a pane running `cmd.exe /c "ping -n 700 ..."`
lost its `ping.exe` child when closed, and a pane started with a bare `ping` lost it, checked with `tasklist` **[V]**. It
does not end processes with a console of their own: a bare `claude` pane closed in the middle of a tool call lost
`claude.exe`, while the Git Bash shells, their `conhost.exe` and `sleep.exe` of the tool call ran on **[V]**. Under the
launcher, which holds `claude` in a kill-on-close Job Object (`proc::OwnedChild`, what `headwork launch` uses), closing
the pane ended the whole tree: launcher, `claude.exe`, the `pwsh.exe` and `cmd.exe` of a running tool call and their
`conhost.exe` **[V]** (`zellij_probe hold`, below).
Closing the last pane of a session was not tried; a session without panes ends, which `close_workspace` makes no
difference to. `run --in-place --close-replaced-pane` ends the replaced pane's program the same way **[V]**.

## Limits

- With project sessions a workspace is one tab: a pane the user moves to another tab leaves it, and the tick reports the
  worker's pane lost.
- No tabs without a client: project sessions make each tab under a hidden client (a hidden console on Windows, a pty on
  macOS); a client that never attaches falls back to a session per task.
- No pid for a pane, no start time.
- No clickable choices.
- A session's size with no client is 50 columns by 50 rows, so geometry is only relative until a client attaches; a
  session keeps the size of the last client after it leaves **[V]**. At 50 columns Claude still shows "esc to interrupt",
  so a busy pane reads `Busy` **[V]**; panes split from such a session are 25 columns wide.
- A client shows one session, and in `workspaces` mode with `zellij_sessions = "task"` every task has its own session, so
  the user switches sessions to see another task; with `"project"` the project's tasks are tabs of one session.
- A session nobody typed in is deleted when the user switches away through the session manager unless headwork touched it
  (see "Session lifetime on a switch away"); not with locked mode, where `Ctrl o d` (detach) is the safe way out. The
  Windows (ConPTY) Enter touch is verified (2026-12-17, item 795): a touched probe session survived `Ctrl o w`, an untouched
  one was deleted.
- Claude Code reports no state to Zellij on Windows (see "States").
- The server's environment is that of whoever created the session (cleaned as above).
- A stack made with no client attached hides the covered panes (`is_suppressed`) instead of collapsing them; it is the same
  rectangle in `list-panes`, which the layout treats as one leaf.

## Fixes since the adapter

Every Zellij fix merged after the adapter (`55903b98`, PR #324), by area: what broke, what fixed it, and the test that
covers it. Backlog items are `item N`, pull requests `#N`. Tests are in `crates/adapters/tests/zellij/` unless named
otherwise.

### Sessions and touch

| Change | What broke | What fixed it | Covered by |
|---|---|---|---|
| item 778, #484 | A session's server ran inside its creator's kill-on-close Job Object and died with it; an `EXITED` session of the same name came back with its old panes | `Cli::attach` starts `attach -b` with `CREATE_BREAKAWAY_FROM_JOB` (`leave_the_job`); `ensure_workspace` deletes an `EXITED` session of that name first (`parse_exited_sessions`), event `host-session-reset` | `an_exited_session_of_the_same_name_is_deleted_before_a_new_one_is_made`; the job breakaway was checked live **[V]** (`docs/decisions/2026-12-16-zellij-session-lifetime.md`) |
| item 102, #490 | Zellij 0.46 deletes a session that never had client input when the user switches away (upstream #5879); the worker was lost as `process-lost` | A pty client (`Runner::touch_client`, `portable-pty`) pressed `Ctrl o`, `Esc` once per session, with markers and three tries; the tick stage `session_touches`; `session_deleted` and the event `host-session-deleted` in `lost.rs` | Superseded by #500 below; kept: `a_lost_session_the_host_deleted_says_so_in_the_event_and_the_recap` and `a_lost_session_the_host_still_has_keeps_the_plain_recap` (`crates/headwork/tests/tick.rs`) |
| item 794, #492 | On Windows the touch client never attached: ConPTY's cursor query (`ESC[6n`) went unanswered, so every touch timed out after 8 s | `CursorQueries` counts the queries in the client's output, also split across reads, and `touch_client` answers each with `ESC[1;1R` | `cursor_queries_are_counted_also_when_split_across_reads`; `crates/adapters/tests/zellij_touch.rs` (live, real session) |
| item 802, #500 | `Ctrl o` and `Esc` do not count as input (`terminal_command_submitted` is set only by an Enter), so touched sessions were still deleted; markers left sessions untouched for good | `touch` writes `\r` through a real client on every open and spawn (`spawn`, `ensure_workspace`, `ensure_workspace_in`), at most once a second (`TOUCH_DEBOUNCE`); the tick stage `session_touches` touches every live session with a label folder and no client (see "Session lifetime on a switch away"), once since item 824 (marker `.entered`); attempts, the locked-mode skip and the `zellij-locked` doctor check removed | `a_new_session_is_touched_and_the_event_says_so`, `a_burst_of_touches_in_one_second_costs_one_client`, `an_existing_session_is_touched_when_it_is_opened_again`, `a_spawn_touches_its_session_and_a_failed_touch_does_not_fail_it`, `the_tick_touches_a_live_session_with_no_client_once`; `the_tick_gives_the_host_a_chance_to_touch_untouched_sessions` (`crates/headwork/tests/tick.rs`) |
| item 795, #505 | The Enter touch was unverified on Windows; a session that ended while the tick listed its panes failed the pass with a parse error | Live check: a touched session survived `Ctrl o w`, an untouched one was deleted **[V]**; `Zellij::listed` re-lists sessions when `list-panes` prints something it cannot parse and reports a vanished session as not found, which `surfaces` treats as gone | The live check; `a_session_that_ended_while_its_panes_were_listed_has_no_surfaces` (`crates/adapters/tests/zellij/sessions.rs`) |

### Pane lookup

| Change | What broke | What fixed it | Covered by |
|---|---|---|---|
| trial, #483 | `dump-screen` glues soft-wrapped rows, so an idle Claude pane read as `Absent` or as a `Draft` of an old prompt and PR comment lines were never typed | `read_screen` cuts lines at `pane_content_columns` (`screen_rows`, wide characters counted twice) and takes the cursor from the listing (`viewport_screen`) | `glued_rows_are_cut_at_the_pane_width_counting_wide_characters_twice`, `an_idle_claude_pane_reads_as_idle_once_its_rows_are_cut_apart`, `read_screen_takes_the_width_and_cursor_from_the_listing` |
| item 105, #491 (item 808 settled it) | `zellij run` right after a client attached or left printed no pane id, so a launch found no pane, and the failed launch left its `claude` running | `started` falls back to the newest pane with the label as title (`new_pane`, looked for during `RUN_LOOKUP`, 2 s); `launch.rs` `end_orphan` and the tick's `starts` stage end what a failed launch left; an analysis returns its item to the backlog once every try of its start failed | `a_run_that_printed_no_pane_id_is_found_by_its_title`; `an_unconfirmed_analysis_holds_the_item_until_its_start_times_out_and_can_be_retried` (`crates/headwork/tests/actions.rs`) |

Item 808 rebased #491 onto master after #492 to #503 had landed, found none of its three changes covered there, and merged
it whole (`af6b718a`).

### Launch and resume

| Change | What broke | What fixed it | Covered by |
|---|---|---|---|
| item 805, #499 | A resume could start a second worker session for a task that still had one | Host-neutral: `launch.rs` `refuse_second_worker`, `open.rs` `end_earlier_sessions` (`docs/decisions/2026-12-25-one-way-to-open-a-task.md`) | `a_second_launcher_for_a_task_with_a_running_session_is_refused_and_logged` (`crates/headwork/tests/close_reap.rs`) |

### Notify

| Change | What broke | What fixed it | Covered by |
|---|---|---|---|
| item 778, #484 | `notify` reported success with no client attached, so the push outbox moved its cursor past a notice nobody saw | No client is an error from `notify` (not from `show_blocked`), so the outbox retries | `notify_fails_when_no_client_is_attached_but_show_blocked_does_not` |
| item 789, #487 | `notify` went to the first session only, so a user attached to another session got nothing | `notify` asks each live session for its clients (`action list-clients`, `parse_clients`) and sends to every session with one (`deliver_notice`); a session gone in between is skipped; none reached is the error above | `list_clients_rows_with_a_numeric_id_are_the_clients`, `notify_goes_to_the_session_that_has_a_client_and_to_no_other`, `notify_reaches_every_session_with_a_client`, `notify_with_no_client_anywhere_fails_without_a_prompt`, `notify_without_a_session_fails_and_makes_no_further_call`, `notify_skips_a_session_that_went_away_and_notifies_the_rest`, `notify_fails_when_the_only_client_detached_before_the_send` |

### Desk and console layout

| Change | What broke | What fixed it | Covered by |
|---|---|---|---|
| item 790, #488 | One session per task meant switching sessions for every task | Opt-in `[machine] zellij_sessions = "project"`: a project's tasks are tabs of one session, made under a hidden client when none is attached, with a fallback to a session of their own (see "Tabs"; `docs/decisions/2026-12-16-zellij-project-sessions.md`) | `a_fresh_project_session_renames_its_first_tab`, `a_new_tab_is_made_through_the_attached_client`, `a_hidden_client_is_started_when_none_is_attached`, `a_control_tab_opened_with_no_client_goes_through_a_hidden_client_and_stays_a_tab`, `a_new_tab_that_never_appears_falls_back_to_a_session_of_its_own`, `a_tab_is_found_by_title_after_a_lying_id_without_a_second_new_tab`, `a_blocked_pane_marks_its_tab_only_with_project_sessions`, and the other tab tests |
| item 796, #495 | The desk and every console made sessions of their own beside the project sessions | `ensure_control_tab`: with project sessions they are tabs of one session `headwork-control`, else their own workspace as before | `the_control_tab_is_a_session_of_its_own_while_project_sessions_are_off`, `control_tabs_share_one_session_with_a_tab_each`, `an_open_control_tab_is_found_again` |

### Doctor

| Change | What broke | What fixed it | Covered by |
|---|---|---|---|
| item 779, #485 | Nothing checked a Zellij machine: version, exited sessions, an attached client | `ops/doctor/zellij_checks.rs`: `zellij-version` (at least 0.46.1), exited sessions named like a workspace, an attached client; worker rules and `docs/operations.md` made host-neutral | `the_zellij_checks_run`, `an_old_or_missing_zellij_warns`, `exited_sessions_with_a_workspace_name_are_listed`, `a_missing_client_is_said_and_an_attached_one_is_not`, `the_notifier_says_zellij_notices_reach_only_an_attached_client` (`crates/headwork/tests/doctor.rs`) |
| item 780, #486 | Phone access had no setup or check | The "Phone" section and the read-only `zellij-web` doctor check | `the_zellij_web_check_runs_only_on_a_zellij_machine_and_is_a_note_when_down`, `the_zellij_web_check_warns_when_the_server_listens_beyond_localhost` (`crates/headwork/tests/doctor.rs`) |

### Host-close log (#876)

Every closing command (`kill-session`, `delete-session`, `kill-all-sessions`, `delete-all-sessions`, `quit`, and `action`
`close-tab*`, `close-pane`, `quit`) appends a line to
`%LOCALAPPDATA%/headwork/host-closes.log` (macOS `~/Library/Application Support/headwork/`, else `$XDG_DATA_HOME` or
`~/.local/share`) before it runs and an `outcome` line after: time, host, command, Rust caller, pid, argv, ancestry (pid and
image), `HEADWORK_HOME`, whether `HEADWORK_TEST_TMP` is set, the guard's under-test verdict and any refusal. It rotates at
1 MiB to `host-closes.log.1`; `HEADWORK_HOST_CLOSE_LOG` overrides the path. Under a test runner the lines go to
`target/tmp/host-closes.log`. A process kill (`proc::kill_tree`, `kill_one`, `end_recorded_tree`) never ends a Zellij
server: each server it leaves is a `spare` line (time, `spare`, `process`, `kill of <root> leaves zellij server <server>`,
Rust caller, pid, `root=`, `server=`), with no `outcome` line, since nothing was closed
(`docs/decisions/2026-12-20-stale-parent-kill-tree.md`). A session that ended with no `close` line there was not closed
by headwork (the likeliest other cause is `Ctrl+q` on an attached client). `kill-session` and `delete-session` from `close_workspace` and `end_control_sessions`
also record the store event `host-session-closed` (`<session>: <operation>`). The doctor check `zellij-quit-key` warns
while `Ctrl q` is still bound to `Quit` in the Zellij config. The top-level `on_quit` option decides the verdict: `"detach"`
passes (`Ctrl q` detaches), `"ask_detach"` warns more softly (Enter detaches, a deliberate quit still ends the session),
`"ask_quit"` (the default, also when the option is missing or commented out) and `"quit"` warn. The fix is
`on_quit "detach"` or binding `Ctrl q` to `Detach`. See
`docs/decisions/2026-12-19-host-close-log.md`.

### Before the cutover

The backlog holds the state of each; this list only names them.

- Item 784: the cutover of this machine from wmux to Zellij, the user's, on a quiet evening (pause dispatch, merge the
  claude-config cutover pull request of item 783, park, `install.sh --settings`, `headwork migrate apply`, open the Zellij
  app, resume, check).
- Item 788: Zellij's inbox shows no Claude state on Windows, because Zellij 0.46.1 there never answers Claude's OSC 7501
  probe; headwork's own states come from hooks, so it matters for the phone view only.
- Item 780: the phone view through `zellij web` and `tailscale serve`; its remaining steps (the login token, the logon task,
  `tailscale serve`) are the user's, listed in the cutover note.
- Items 785 and 786: uninstall wmux, then remove its leftovers from the Claude config. The wmux adapter was deleted
  (`docs/decisions/2026-12-19-wmux-deleted.md`).

## Trial 2026-12

A live trial of the adapter on this Windows machine (Zellij 0.46.1, Claude Code 2.1.348 on Haiku, sessions `hw-trial-a`,
`-b`, `-c`), driven through `crates/adapters/examples/zellij_probe.rs`: one command per trait method, run against real
sessions whose names must start with `hw-`, with pane labels in `target/zellij-probe`. A client was attached headless
through a ConPTY (pywinpty) at 200x50 and 160x45. Run it as
`cargo run -p headwork-adapters --example zellij_probe -- <command> ...`; with no command it prints the list.

Passed:

- A new session from a plain shell, a program spawned into it with its label, a fresh session's shell replaced in place,
  two more panes split beside it as a client shows them (lead left, parts stacked down the right), and a pane stacked
  under another (one leaf, the covered one suppressed) **[V]**.
- `read_screen`, after the fix in "Screen", and `send_text` and `send_key` on a Claude pane: a prompt typed and
  submitted, a turn interrupted with Esc, an `AskUserQuestion` answered with `1` **[V]**.
- A PR comment line (`headwork: PR #12 comment from ...: [src/lib.rs:10] ... (pr_reply 345)`, a fake comment, nothing
  sent to GitHub) typed into an idle pane: `Idle` before, `Draft` once typed, `Busy` after Enter, Claude answered it,
  `Idle` after **[V]**.
- The blocked title and `prompt notify`, with and without a client; `clear_blocked` **[V]**.
- The session id of a Claude pane started with `--session-id` and, after its pane was closed, with `--resume` in a new
  pane; the resumed session remembered its conversation, as a park and resume restarts it **[V]**.
- A close under the launcher's Job Object ends the whole tree **[V]**; a bare close does not (see "What a close ends").
- `session_procs` and `reap` use the pids the launcher and the hooks record and the machine's process
  table, never a pane's pid, so they need none from the host (read in the code, not run).

Failed:

- `read_screen` glued Claude's rows, so an idle pane read as `Absent` or as a `Draft` of an old prompt; fixed in this
  change (see "Screen").
- `surface_states` never showed `Working` or `NeedsYou` for Claude, because Zellij 0.46.1 on Windows does not answer
  Claude's OSC 7501 probe (see "States"). headwork reads its states from hooks, so only Zellij's own inbox misses them (backlog #788).

### Live use since 2026-12-16

The separate trial home of backlog #787 was not run, because headwork's own use on Zellij since the switch from wmux
(2026-12-16 01:42 local, 00:42Z) covers its steps; the guard rule `worker-admin` is unchanged. Counts come from
`headwork log --limit 200000`, events from 2026-12-16T00:42Z on unless noted.

| Step | Evidence (event names from `headwork log`) | Status |
|---|---|---|
| spawn into a Zellij session, the shell replaced, the title set | every task since the switch; `host-session-reset` 2026-12-16T18:42Z (an exited session deleted and created again) | Verified by use |
| hooks drive working, an ask and idle; blocked title and notify | `ask-opened`: 108 on 2026-12-15 and 16, 46 of them since the switch; states come from hooks (Zellij's own inbox gap stays backlog #788) | Verified by use |
| the tick types a PR comment line into an idle pane | none yet: the last `pr-comment-delivered` is 2026-12-12T02:09Z, before the switch; the probe verified the same `send_text` path | Watch: the first `pr-comment-delivered` after 2026-12-16T00:42Z confirms it; a failure shows as `pr-comment-held` and the comment is not lost |
| park, then resume with `--resume` in a new pane | `park-finished` 2, `auto-resume` 6, `resume-finished` 4, `resume-retry` 1 | Verified by use |
| close ends the whole tree | `auto-closed` 19, `self-close` 26 | Verified by use |
| console | shares the `ensure_workspace` path the desk took when it made and remade the `headwork` session | Verified through the shared path |
| reap | does not depend on the host (pids from the launcher and the hooks, the machine's process table) | Need no Zellij trial |

## Phone

The phone views and types into the Zellij sessions through `zellij web`, bound to localhost and published on the tailnet
only with `tailscale serve`. Answers to Claude asks on the phone keep going through Claude Remote Control. Checked on
Zellij 0.46.1 on Windows **[V]**: `zellij web --start -d` printed `Web Server started on 127.0.0.1 port 8082`, `--status`
printed `Web server online with version: 0.46.1. Checked: http://127.0.0.1:8082`, `netstat` showed one listener on
`127.0.0.1:8082`, and `--stop` ended it; offline, `--status` prints `Web server is offline, checked: ...` and exits 0.

Config, in `%APPDATA%/Zellij/config/config.kdl` (the defaults, spelled out so a later edit cannot widen them silently;
a change needs a server restart):

```kdl
web_server_ip "127.0.0.1"
web_server_port 8082
```

Never set `web_server_ip` to anything but `127.0.0.1`, and never set `dangerously_allow_web_serving_without_a_certificate`:
there is no LAN bind and no `tailscale funnel`. Tailscale terminates the HTTPS.

- Start at logon: a scheduled task that runs `"%LOCALAPPDATA%\Zellij\zellij.exe" web --start -d` at logon of the user
  (for example `schtasks /Create /TN "zellij web" /SC ONLOGON /TR "\"%LOCALAPPDATA%\Zellij\zellij.exe\" web --start -d"`). By hand:
  `zellij web --start -d`; `zellij web --status`; `zellij web --stop`.
- Token: `zellij web --create-token --token-name phone` prints the token once; it cannot be read again. Use
  `--create-read-only-token` for a watch-only login. `zellij web --list-tokens` lists names and dates.
- Publish on the tailnet only: `"C:\Program Files\Tailscale\tailscale.exe" serve --bg 8082` serves
  `https://<machine>.<tailnet>.ts.net` to the tailnet and forwards to `127.0.0.1:8082`; `tailscale serve status` shows it.
  Open that address on the phone and log in with the token.
- Revoke: `zellij web --revoke-token phone` (one), `zellij web --revoke-all-tokens` (all). To take the phone view away
  entirely: `tailscale serve reset`, then `zellij web --stop` and remove the scheduled task.

Only the user creates tokens and runs `tailscale serve`. `headwork doctor` has a read-only `zellij-web` check on a Zellij
host: it runs `zellij web --status`, is fine and says so when the server is down (the phone view is optional), and warns
when the address it reports is not localhost.
