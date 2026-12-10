# cmux, the macOS terminal host

`crates/adapters/src/host/cmux.rs` drives [cmux](https://github.com/manaflow-ai/cmux) (checked against 0.65.2, build
113, on macOS 26) through its command line. It is the host on macOS without any key (`[machine] host = "cmux"` only overrides the OS pick); `host_bin` overrides the
program, else `CMUX_BUNDLED_CLI_PATH` (set in cmux terminals), else
`/Applications/cmux.app/Contents/Resources/bin/cmux`, else `cmux` on `PATH`.

Almost every call is `cmux rpc <method> '<json>'`, the CLI's passthrough to the v2 socket API: JSON in, JSON out, UUID
handles that stay valid, and no draft guard (the `send` and `send-key` commands refuse while a Claude dialog is open,
which would block answering the trust dialog). The sidebar status commands and `sessions list` have no socket method
and run as plain commands. Every row below was tried on the machine with cmux running; `[V]` marks what a real
headwork worker exercised end to end.

| Trait method | cmux | Notes |
|---|---|---|
| `ping` | `rpc system.ping {}` → `{"pong": true}` **[V]** | a failure means not running |
| `workspaces` | `rpc system.tree {"all":true}` **[V]** | every window's workspaces |
| `ensure_workspace` | find by title in the tree, else `rpc workspace.create {title, cwd, focus:false}` **[V]** | `focus:false` everywhere, so headwork never takes the user's view |
| `spawn` | `rpc surface.create {workspace_id, pane_id?, working_directory, initial_command, focus:false}` **[V]** | see "Starting a program" |
| `spawn` with `replace_tab` | the pane's selected surface from the tree, closed after the program's surface opened **[V]** | |
| `layout` | the workspace's `layout` in `system.tree`: `{pane}` leaves, `{direction, split, children}` splits **[V]** | `vertical` stacks top and bottom, `horizontal` sits side by side, as in wmux |
| `split` | the first pane in layout order, its selected surface: `rpc surface.split {surface_id, direction: down/right, focus:false}` **[V]** | cmux splits any pane either way; the adapter keeps the trait's contract |
| `split_pane` | `rpc surface.split {direction:"right"}` on the pane's selected surface **[V]** | equal halves by default |
| `close_pane` | `rpc surface.close` for each of its surfaces | cmux has no pane close; a pane goes with its last surface **[V]** |
| `panes` | `rpc surface.list {workspace_id}` per workspace; the label is read back from `initial_command` **[V]** | cmux keeps no registry of started programs |
| `surfaces` | the panes' `surface_ids` in the tree **[V]** | |
| `surface_states` | `cmux sessions list --json --agent claude` **[V]** | records cmux's own Claude hooks keep; `running` → `working`, `needsInput` → `blocked`, `idle` stays; only `active_for_surface` rows of open surfaces |
| `read_screen` | `rpc surface.read_text {surface_id, lines, scrollback:true}` **[V]** | works for a workspace never shown |
| `send_text` | `rpc surface.send_text {surface_id, text}` | |
| `send_key` | `rpc surface.send_key {surface_id, key}` for `enter` and `escape`; a char and Ctrl+char as text (`\u{3}` for Ctrl+C) | cmux names only a few Ctrl keys |
| `rename_surface` | `rpc tab.action {action:"rename", surface_id, title}` **[V]** | an OSC title from the program does not replace it |
| `close_surface` | `rpc surface.close {surface_id, force:true}` **[V]** | without `force` cmux refuses a surface whose program runs (`confirmation_required`) |
| `close_workspace` | `rpc workspace.close {workspace_id, force:true}` **[V]** | same |
| `kill_agent` | `close_surface`; an already closed one is fine; a workspace's last surface, which cmux refuses to close (`invalid_state: Cannot close the last surface`), goes with `close_workspace` **[V]** | see "What a close ends" |
| `show_blocked` | `cmux set-status headwork-<surface> "<question> (1 … · 2 …)" --workspace W --icon bell.fill --color #FF9500 --priority 100`, then `rpc notification.create_for_surface` **[V]** | no buttons: see `docs/decisions.md` (2026-11-21) |
| `clear_blocked` | `cmux clear-status headwork-<surface> --workspace W` **[V]** | nothing to do once the surface is gone |
| `notify` | `rpc notification.create {title:"headwork", body}` | |

## Starting a program

`initial_command` on `surface.create` replaces the terminal's shell with a one-shot program: cmux runs
`/usr/bin/login -flp <user> /bin/bash --noprofile --norc -c "exec -l <initial_command>"`, the surface closes when the
program exits, and the workspace closes with its last surface. (`initial_input` instead types the text into a live
shell.) The program gets cmux's own environment, not the caller's: `PATH` is `<surface shims>:<cmux bin>:/usr/bin:/bin:
/usr/sbin:/sbin`, and `startup_environment` cannot change `PATH`. So the adapter starts

```
/usr/bin/env HEADWORK_HOST_LABEL=<label> "PATH=${PATH%%:*}:"'<caller PATH>' '<argv0>' '<argv1>' ...
```

`${PATH%%:*}` keeps the surface's shim folder first, so `claude` still goes through cmux's wrapper (which adds cmux's
hooks and keeps headwork's `--session-id`); the caller's `PATH` (without other surfaces' shim folders) finds `git`,
`gh` and the rest. `surface.list` gives `initial_command` back, which is where `panes` finds the label.

A program that exits within Ghostty's abnormal-exit window (about 250 ms) leaves the surface open with "Ghostty failed
to launch the requested command"; such a surface still counts as running in `panes`.

## What a close ends

Tried on 2026-11-21 (cmux 0.65.2, Claude Code 2.1.311, macOS 26) with a throwaway surface and with real headwork
workers whose `Bash` ran `sleep` with `run_in_background`, `nohup sleep … &` and `(sleep … &)`:

- `surface.close` or `workspace.close` with `force` sends `SIGHUP` to the surface's foreground process group, and
  `SIGKILL` to that group about 11 seconds later. A plain child ends; a `nohup` child or one that ignores `SIGHUP`
  outlives the hangup but not the later kill.
- A process in a session of its own (`setsid`) survives both, adopted by `launchd`.
- `claude` starts every `Bash` command as a session of its own. Its `run_in_background` commands stay its children
  and end with it (and with `kill_tree`). A `nohup cmd &` or `(cmd &)` from a `Bash` call is adopted by `launchd` in
  that command's session: neither the hangup, nor the launcher's kill of `claude`'s process group, nor `kill_tree` by
  parent links reaches it. Its environment cannot be read back either (macOS shows none for `/bin` programs).
- What it keeps is its working folder, the task's worktree. So `close` ends, once the tree is gone and before it removes
  the worktree, every process adopted by `launchd` that runs in one of the task's worktrees and started while its
  session ran; `reap` ends the same for every ended session after its settle time, which covers a surface the user
  closed (`core/src/reap.rs`). A main-only task has no folder of its own, so its detached processes stay; the worker
  rules send long-running work through `job_start`, which is never ended this way.

## Outside a cmux terminal

The socket's default mode is `cmuxOnly` ("only processes started in cmux terminals"), and the adapter always goes
through the bundled CLI. From a cmux terminal even `env -i HOME=$HOME USER=$USER PATH=/usr/bin:/bin <bundled cmux> rpc
system.ping '{}'` answers pong, because the process still descends from cmux. A launchd job does not: tried on
2026-11-21 with a throwaway LaunchAgent (parent pid 1, `PATH=/usr/bin:/bin`) running the bundled CLI's `rpc
system.ping`, `cmuxOnly` answered `Access denied - only processes started inside cmux can connect`.

With `automation.socketControlMode = "automation"` ("also accepts other apps running as this Mac user"; cmux Settings,
Automation, or `"automation": { "socketControlMode": "automation" }` in `~/.config/cmux/cmux.json`) the same job got
`{"pong": true}`. The launchd tick (`headwork tick --install`, `ops/launchd.rs`) needs that mode (`tick --loop` under `KeepAlive`); `password` mode would
also do but puts a secret in the plist, and `allowAll`/full open access accepts any local process.

## Workspace groups

Tried on 2026-11-21 (cmux 0.65.2) with throwaway groups and workspaces named `headwork-test…`, all removed afterwards,
for the lead plan (`docs/leads.md`). headwork does not use groups: the user chose tabs in one workspace per task. This
records what cmux offers in case that changes.

cmux has collapsible sidebar groups of workspaces (`cmux workspace-group …`, socket `workspace.group.*`, capabilities
`workspace.groups.v1`, `workspace.group_create.v1`, `workspace.create_in_group.v1`, `workspace.group_actions.v1`).
Groups belong to one window (`list` answers with its `window_id`). There are no folders or nested groups.

| Operation | Call | Result |
|---|---|---|
| list | `rpc workspace.group.list {}` | `groups`: `id`, `ref` (`workspace_group:N`), `name`, `anchor_workspace_id`, `anchor_workspace_provenance` (`generated` or `user`), `member_workspace_ids` in sidebar order, `is_collapsed`, `is_pinned`, `custom_color`, `icon_symbol`, `external_id`, `idempotency_key`; newest group first **[V]** |
| create | `rpc workspace.group.create {name, cwd, focus:false, idempotency_key}` | makes the group with a generated anchor workspace (a shell, titled with the group's name); the same key again answers `created: false` with the same group, a key whose group is gone makes a new one **[V]** |
| create from workspaces | `cmux workspace-group create --name N --from <ws>,… --json` | the first workspace becomes the anchor (`user`); the socket key for `--from` was not found (`workspace_ids`, `from`, `member_workspace_ids` are ignored) **[V]** |
| new workspace in a group | `rpc workspace.create {title, cwd, focus:false, group_id, group_placement:"end"}` | answers `group_id`; without `group_placement` it goes after the current or to the top **[V]**. `workspace.group.new_workspace {group_id}` ignores `title` (the workspace is called `Terminal`) **[V]** |
| add, move between groups | `rpc workspace.group.add {group_id, workspace_id}` | a workspace in another group leaves it **[V]** |
| remove | `rpc workspace.group.remove {workspace_id}` | **[V]** |
| rename | `rpc workspace.group.rename {group_id, name}` | renames a generated anchor's workspace too, not a `user` anchor **[V]** |
| collapse, expand, pin, colour, icon | `collapse`, `expand`, `pin`, `unpin`, `set_color {hex}`, `set_icon {symbol}` with `group_id` | a collapsed group stays collapsed when a workspace is added **[V]** |
| order | `cmux workspace-group move <group> --to-index 0` (also `--before`, `--after`) | **[V]** |
| anchor | `rpc workspace.group.set_anchor {group_id, workspace_id}` | provenance becomes `user` **[V]** |
| dissolve | `ungroup <group> [--remove-generated-anchor]`, `delete <group>` | members stay as plain workspaces **[V]** |
| delete with workspaces | `rpc workspace.group.delete {group_id, close_workspaces:true}` | closes every member, answers `closed_workspace_count` **[V]** |
| focus | `workspace.group.focus` | selects the anchor; takes focus, so not tried |

None of the calls tried moved the user's selected workspace. Lifecycle, all **[V]**:

- Closing the anchor promotes the next member; closing the last member removes the group.
- A group with a generated anchor dissolves, closing that anchor, as soon as its last other member closes or is removed.
  A `user` anchor alone keeps its group.
- `system.tree` does not show group membership; only `workspace.group.list` does.
- Whether groups survive a cmux restart was not tried.

## Tabs in one workspace

What the lead plan uses, tried the same day: `surface.create {workspace_id, initial_command, focus:false}` twice on a
fresh workspace put both programs as tabs in its one pane, and the workspace's selected tab stayed the shell. `tab.action
rename` titled one, and `surface.close {force:true}` on another left the rest. The user's view did not move **[V]**.

`surface.create` with a `workspace_id` that does not exist does not fail: it opens the surface in the caller's
workspace **[V]**. The adapter compares the `workspace_id` in the answer (read back from `system.tree` when the answer
lacks it) with the one it asked for, in `spawn`, `split` and `split_pane`. On a mismatch it closes the new surface with
`surface.close {force:true}` and fails with a `HostError` naming both workspace ids; a surface the tree cannot place
fails too.
