# The tick reads the Zellij listings once per pass (2026-12-21)

Backlog #123, item #126. A full pass made 37 Zellij spawns: `list-sessions` 9 times and `list-panes --json --all` 28 times,
22 of them in `lost_sessions` alone (`surface_present` and `workspace_exists` per running task).

- Choice: `TerminalHost::begin_pass` and `end_pass`. `tick_pass` calls `begin_pass` once the host answered its ping and
  `end_pass` when the pass ends however it ends (`HostPass`, a drop guard). Between them `Zellij` answers `session_list` and
  `list_panes` from what it read first (`PassSnapshot`: the session list, and the panes of each session, taken lazily on
  first use). No state outlives the pass; outside a pass nothing is cached.
- Invalidation: every Zellij command except `--version`, `list-sessions`, `list-panes`, `list-clients`, `list-tabs`,
  `dump-screen` and `send-keys` drops the snapshot (`Zellij::exec`), as do `touch_client`, `hidden_client` and the attach
  calls. A new tab or pane, a close, a kill, a rename and a touch therefore make the next stage read fresh state. The
  allow-list is of reads, so a verb added later invalidates by default.
- Rule: a wait never reads the snapshot. A loop that polls for a change (`wait_for_session`, `newest_pane_titled`) lists
  through `list_panes_afresh`, which asks Zellij every time and leaves its answer in the snapshot. Reading the snapshot
  there repeats the first answer, so a new session with no pane yet failed to start with "opened no pane" (backlog #960,
  2026-12-23).
- `dump-screen`, `send-keys` and `list-tabs` stay direct; `list-clients` too.
- Fake host: `FakeHost::host_reads` counts the read-only listings (workspaces, panes, surfaces, surface states) with the same
  rule: inside a pass one read serves until a call that changes panes or sessions. `crates/headwork/tests/tick.rs` pins a
  quiet pass of three running tasks at 1 read (7 without the snapshot); `crates/adapters/tests/zellij/snapshot.rs` pins the
  Zellij commands, including the drop after `close-pane`.
- Cost: a stage may see a listing up to one stage old when nothing in between changed panes through headwork; a pane that
  exits on its own mid-pass shows at the next pass.
