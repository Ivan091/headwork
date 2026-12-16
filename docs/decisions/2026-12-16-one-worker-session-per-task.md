# One live worker session per task

Item #805. After the Zellij session of task item-797 was deleted at 18:53, the resume at 19:03 opened a pane whose
`zellij run` printed no pane id. `resume_task` took that for a failure and opened the pane again with the same session id,
so two launchers started `claude` within 400 ms (`resume-retry`, then a refused `session-started`). A session that
survived the lost pane could also keep committing while the new one read a recap built before that commit.

Decision:

- `headwork launch` refuses to start when any session of the task, its own included, has a recorded process (not its
  own pid) that still runs as itself, logs `duplicate-launch-refused` and exits with an error before touching the task.
- The resume retries a failed pane open only when no launcher of the task runs; otherwise it logs
  `resume-retry-skipped` and keeps the pane that exists.
- A resume ends the processes of every earlier session of the task first (`earlier-session-ended`), then builds the
  handoff, so the mechanical recap reads the branch head after the last stray session stopped committing.
