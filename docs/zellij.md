# Zellij, the terminal host for Windows and macOS

`crates/adapters/src/host/zellij.rs` drives [Zellij](https://zellij.dev) (checked against 0.46.1 on Windows 11) through
its command line. Select it with `[machine] host = "zellij"`; `host_bin` overrides the program, else `zellij` on `PATH`,
else `%LOCALAPPDATA%/Zellij/zellij.exe` (Windows) or `/opt/homebrew/bin/zellij`, `/usr/local/bin/zellij` (macOS). It
works from a plain shell outside any session: every call addresses a session with `zellij -s <session> ...`.
`[V]` marks what was run live on this machine (sessions `hw-zellij-probe*`, all killed and deleted afterwards).

## Model

One Zellij session is one headwork workspace; Zellij panes are headwork's panes and surfaces (a pane never holds several
tabs of its own, except a stack, below). Tabs are not used: `zellij action new-tab` in a session with no client attached
prints an id and creates nothing **[V]**. Ids: workspace = the session name (letters, digits, `-`, `_`; anything else in
a title becomes `-`); pane = surface = agent = `<session>:<n>` where `n` is the number of `terminal_<n>`. Pane numbers
grow within a session and are not reused.

## Trait methods

| Trait method | Zellij | Notes |
|---|---|---|
| `ping` | `zellij --version` **[V]** | Zellij has no always-on server; failing to run it is `NotRunning` |
| `workspaces` | `list-sessions -n` **[V]** | lines marked `EXITED` are ignored; "No active zellij sessions found." (exit 1) is an empty list |
| `ensure_workspace` | live session of that name, else `attach -b <name>` in `cwd` with a cleaned environment **[V]** | then waits for the first pane, and closes the floating first-run `about` plugin pane, which makes every split fail with "Cannot split a pane while floating panes are visible" **[V]** |
| `spawn` | `-s S run --close-on-exit --no-focus --cwd D --name LABEL [...] -- argv` prints `terminal_<n>` **[V]** | the program runs directly, no shell |
| `spawn` `Target::Tab` | plain `run` **[V]** | Zellij picks the biggest free area |
| `spawn` `Pane{replace_tab:false}` | `run --stacked` with `ZELLIJ_PANE_ID=<n>` **[V]** | lands in the pane's rectangle |
| `spawn` `Pane{replace_tab:true}` | `run --in-place --close-replaced-pane` with `ZELLIJ_PANE_ID=<n>` **[V]** | the new pane takes the old pane's place, the old one is closed |
| `layout` | `action list-panes --json --all`, geometry of terminal, non-floating panes **[V]** | see "Layout" |
| `split` | first pane of the layout: `run --direction down/right --cwd <its cwd> -- <shell>` with `ZELLIJ_PANE_ID` **[V]** | the shell is Git Bash on Windows, `bash` elsewhere |
| `split_pane` | the same, direction right **[V]** | |
| `close_pane`, `close_surface`, `kill_agent` | `action close-pane --pane-id terminal_<n>` **[V]** | closing an unknown pane exits 0; a session already gone is tolerated |
| `close_workspace` | `kill-session`, then `delete-session` **[V]** | "not found" is ignored; the labels folder of the session is removed |
| `panes` | `list-panes` of every live session | see "Labels" |
| `surfaces` | the session's non-plugin pane ids **[V]** | |
| `surface_states` | `list-panes` attention **[V]** | see "States" |
| `read_screen` | `action dump-screen --full --pane-id` **[V]** | trailing blank lines trimmed, last N lines |
| `send_text` | `action write-chars --pane-id P -- <text>` **[V]** | the `--` lets text start with `-` |
| `send_key` | `send-keys Enter`, `send-keys Esc`, `send-keys "Ctrl c"` **[V]**; a char as text | |
| `rename_surface` | `action rename-pane --pane-id` **[V]** | a missing pane exits 0 |
| `show_blocked` | rename to `<title> · needs you: <question> (1 … · 2 …)` **[V]**, then `prompt notify` | see "Blocked state" |
| `clear_blocked` | strips the ` · needs you: ` suffix from the current title **[V]** | |
| `notify` | `prompt notify` in the first live session | no session: nothing to do |

## Environment

`zellij attach -b` starts the server, and the server and every pane inherit the environment of the process that created
it **[V]**; `zellij run` does not pass the caller's environment to its pane. So the creating process's variables must not
leak into every later pane: `ensure_workspace` removes every variable starting with `CLAUDE`, `ZELLIJ`, `WMUX_`,
`CMUX_`, and `HEADWORK_` except `HEADWORK_HOME` (`zellij::variables_to_drop`). Every other call removes `ZELLIJ`,
`ZELLIJ_SESSION_NAME` and `ZELLIJ_PANE_ID` from the child's environment (headwork may itself run in a Zellij pane) and sets
`ZELLIJ_PANE_ID` only to aim `run` and `prompt notify` at one pane.

Panes get `ZELLIJ=0`, `ZELLIJ_SESSION_NAME` and `ZELLIJ_PANE_ID` (a bare number). The surface a program runs in is
therefore `<ZELLIJ_SESSION_NAME>:<ZELLIJ_PANE_ID>` (`HostKind::surface_from_env`); the three variables are in
`resume::SURFACE_VARS`, so detached children (park, restart, resume, close) do not inherit a surface.

`ZELLIJ_PANE_ID` is how a command is aimed at one pane: `zellij run` has no pane option, and neither `action
focus-pane-id` nor the variable aims `action new-pane` (it splits the pane the session considers focused) **[V]**, which is
why `split` uses `run` rather than `new-pane`.

## Labels

Zellij keeps one title per pane, and `rename_surface` overwrites it. The label a program was started with is written to
`<HEADWORK_HOME>/host/zellij/<session>/<n>.label` on spawn (`shell` for the panes `split` makes), read by `panes`, and
pruned there for panes no longer listed. One file per pane, so concurrent headwork processes never share a file. `panes`
lists panes with a label file or a command (`terminal_command`); the first shell of a session, which no one started, is
not listed. The label falls back to the title; `running` is `!exited`; `pid` and `started_ms` are not known.

## Layout

`list-panes` gives each pane's `pane_x`, `pane_y`, `pane_columns`, `pane_rows`. Panes in the same rectangle (Zellij
suppresses all but one when a pane is stacked with no client attached) and vertical runs of one-row panes beside their
expanded pane (a stack with a client) form one leaf with several surfaces; the leaf's pane is its first surface. The
panes are then cut by a full-height line (side by side) or a full-width line (down), recursively; the ratio comes from
the sizes. Without a clean cut they sit side by side in equal parts. A one-row pane that is really a split is
indistinguishable from a collapsed stack entry, and a stack's collapsed entries below the expanded one next to another
pane in the same column can be grouped with that pane; both are rare.

## States

`attention.status` of `list-panes` (Claude Code reports it through OSC 7501) takes Idle, Working, Done, NeedsYou, Failed,
Quiet and NewOutput (read from the binary and `zellij.dev/documentation/inbox.html`). `NeedsYou` becomes `blocked`,
`Working` becomes `working`, everything else `idle`. Only panes with a command that have not exited are listed. The
Claude session id is the token after `--session-id` or `--resume` in `terminal_command`. A blocked reason is the
attention text, else its detail body, title or kind. The live probe saw only `Idle`, `NewOutput` and plain programs, so
the Claude-driven transitions are not verified.

## Blocked state

Claude itself raises "Needs you" in Zellij's inbox. headwork adds the question to the pane title and sends `prompt notify
"needs you: ..." --timeout 10s`. With no client attached `prompt notify` fails ("No user is attached to this session",
exit 2) and the adapter ignores that. The renamed title held in the live probe **[V]**. There are no
clickable choices: the user types the key.

## What a close ends

On Windows `action close-pane` ended the pane's whole process tree: a pane running `cmd.exe /c "ping -n 700 ..."` lost
its `ping.exe` child when closed, and a pane started with a bare `ping` lost it, checked with `tasklist` **[V]**.
Closing the last pane of a session was not tried; a session without panes ends, which `close_workspace` makes no
difference to. `run --in-place --close-replaced-pane` ends the replaced pane's program the same way **[V]**.

## Limits

- No tabs without a client, so one session per workspace.
- No pid for a pane, no start time.
- No clickable choices.
- A session's size with no client is 50 columns by 50 rows, so geometry is only relative until a client attaches.
- The server's environment is that of whoever created the session (cleaned as above).
- A stack made with no client attached hides the covered panes (`is_suppressed`) instead of collapsing them; it is the same
  rectangle in `list-panes`, which the layout treats as one leaf.
