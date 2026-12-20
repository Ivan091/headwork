# 2026-12-20: the Windows tree kill drops stale parent links and never ends a Zellij server

Real Zellij sessions (`headwork-control`, `me-sim`) ended with all their panes while tests ran (#909). The cause was
`proc::kill_tree` on Windows: it collected the tree by `parent() == pid`, and sysinfo returns the raw
`InheritedFromUniqueProcessId`, which Windows never updates when the parent dies. Pids are reused, and every Zellij
server has a dead parent, because the `zellij attach -b` that starts it exits at once. So a kill of any process that
took that old pid adopted the server and ended it, deepest first. Under test the guard judged only the root pid, so it
let the kill through. Evidence: `zellij.log` shows `failed to kill pid … Access is denied` at the shutdowns, and every
live server's recorded parent pid names no running process or a later one.

The choices:

- `headwork_core::kill_plan` plans a tree: `descendants` follows a parent link only when the child started no earlier
  than the parent, less `START_SLACK_S` (`process::started_in_order`, now the one rule `reap` and the test guard's
  `ancestry` share), and a start time that could not be read links nothing. It lives beside the guard, not in it,
  because production kills use it. Windows and unix both end the planned tree deepest first; Windows ends a process
  only while its pid still has the planned start time, and unix still ends the root's process group as well, as
  before.
- The table is read once per kill; the plan and the guard judge the same rows. Under test the guard judges every process
  of the tree (`test_guard::judge_tree`), root first. One refusal refuses the whole kill: nothing is ended, and one
  `refused-kills.log` line names the root, the process, its image and the caller.
- In production and under test no process kill ends a Zellij server: a `zellij` image whose command line holds
  `--server`, or whose command line could not be read, so an unreadable one fails closed. The command line is read only
  for `zellij` images. Inside a tree the server is left with its whole subtree (its panes); as the root, `kill_tree`,
  `kill_one` and `end_recorded_tree` fail with `ProcError::ZellijServer` instead of reporting it ended or gone. Each
  server left is one `spare` line in `host-closes.log` with the caller, the root and the server pid. Only Zellij's own
  `kill-session` ends a server.
- The guard test that checks a refused `kill-session` names `headwork-guard-probe-909`, a session no one has, so a guard
  regression could never close the user's real `headwork` session. A second test runs a copy of the test binary named
  `zellij` with `--server` and shows both kills leave it running.
