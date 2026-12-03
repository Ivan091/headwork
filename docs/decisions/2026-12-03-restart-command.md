# 2026-12-03: `headwork restart` (backlog #428)

One command parks, stops headwork's own long-running processes, starts the tick again and resumes (`ops/restart.rs`).

- It reuses `park` and `resume` unchanged, so recaps, the orchestrator and jobs behave as in a hand-made restart.
- It ends only `headwork tick` and `headwork dash`, found by their command line, never itself or an ancestor; the MCP
  servers and launchers are the sessions' and end with the park. A scheduled tick is ended and started through
  `schtasks` on Windows; the macOS launch agent is left to its interval.
- A park that is not safe stops it before anything is ended.
- What holds a task folder is named, never killed: a program running in the folder or naming it in its command line.
  Windows does not tell which program holds an open file handle without unsafe code, so this is the best safe signal.
- Inside a terminal pane it detaches, as `resume` does, since the park closes that pane.
