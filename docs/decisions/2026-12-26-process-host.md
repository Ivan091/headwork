# 2026-12-26: the process host is a test double

Item #902, the third child of the evaluation suite (#899). The fake host records panes and starts nothing, and CI runs no
Zellij, so no test there could see a spawned task run `headwork launch`.

## Choices

- **A test double, not a second terminal host** (charter, "May I build X?" point 5). Nothing a user runs can select it:
  `[machine] host = "process"` is read over a test scratch home (under `target/tmp`) or an eval home, both decided by path,
  and refused over every other home, sandbox homes included. It replaces no real path: Zellij stays the only host.
- **The key.** `machine.host` was retired when Zellij became the only host. Every old value is still ignored with a warning;
  `process` alone is read.
- **State in files.** Spawn, tick and close are separate processes and there is no server, so the panes are kept in
  `<home>/host/process/state.json` under a lock file.
- **Input is a file.** `send_text` appends to the file the program has as standard input. A pipe would need a relay process
  to outlive `spawn`. The cost: a read at the end of the file returns end of file, so a program that waits for input has to
  read again. The fake claude (#903) does so.
- **Ending goes through the home's process table**, so over an eval home only a process its store recorded is ended, as for
  every other kill there. `kill_agent` fails for a refused one; closing a pane, surface or workspace takes it away and
  leaves the program running, still listed in `state.json` and reported once as a `host-program-left` event, so a helper tab the store never recorded does not hold a task in `closing`.
- **The caller is never ended.** Zellij closes panes from its server, outside the pane's tree; this host runs inside the
  closing process, so a program whose tree holds the caller is forgotten and left to end by itself.
- **What it leaves out.** No screen but the log, no titles, no split direction or sizes, and `notify` fails, since nobody can
  see it.
