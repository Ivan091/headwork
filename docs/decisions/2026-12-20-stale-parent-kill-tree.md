# 2026-12-20: the Windows tree kill drops stale parent links and never ends a Zellij server

Real Zellij sessions (`headwork-control`, `me-sim`) ended with all their panes while tests ran (#909). The cause was
`proc::kill_tree` on Windows: it collected the tree by `parent() == pid`, and sysinfo returns the raw
`InheritedFromUniqueProcessId`, which Windows never updates when the parent dies. Pids are reused, and every Zellij
server has a dead parent, because the `zellij attach -b` that starts it exits at once. So a kill of any process that
took that old pid adopted the server and ended it, deepest first. Under test the guard judged only the root pid, so it
let the kill through. Evidence: `zellij.log` shows `failed to kill pid … Access is denied` at the shutdowns, and every
live server's recorded parent pid names no running process or a later one.

The choices:

- `headwork_core::test_guard::descendants` follows a parent link only when the child started no earlier than the
  parent, less `START_SLACK_S`: the rule `ancestry` and `reap` already use. Windows `kill_tree` reads the table with
  start times, plans the tree with `tree_plan` and still ends it deepest first. Unix keeps its process groups, whose
  parent links the system repairs by reparenting.
- Under test the guard judges every process of the planned tree (`kill_tree` and `end_recorded_tree`), root first. One
  refusal refuses the whole kill: nothing is ended, and one `refused-kills.log` line names the root, the process, its
  image and the caller.
- In production and under test, `kill_tree` and `kill_one` never end a `zellij` process whose command line holds
  `--server`, and on Windows the tree leaves out such a server together with its subtree (its panes). The command line
  is read only for `zellij` images. Each server left is one `spare` line in `host-closes.log` with the caller, the root
  and the server pid. A server is ended only through Zellij's own `kill-session`.
- The guard test that checks a refused `kill-session` names `headwork-guard-probe-909`, a session no one has, so a guard
  regression could never close the user's real `headwork` session.
