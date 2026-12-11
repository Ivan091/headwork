# 2026-12-11: a nested claude's hooks never change its parent's task

A `claude -p` that a worker starts inherits `HEADWORK_SESSION`, so its hooks were booked on the worker: its `SessionEnd`
(reason `other`) marked the session ended and moved the task to `interrupted` while the real session worked on (backlog #631,
the #629 analyzer and its spawned task). Hooks now compare Claude's stdin `session_id` with the session's id and its current
conversation (`sessions.conversation_id`, adopted after a `/clear` or `/resume` switch). A nested hook keeps the guards and the
push and pull request records and otherwise only logs `nested-session`; the user chose guards only. A false interruption heals
through the core trigger `SessionAlive` when a hook of the session's own conversation arrives, and pull requests of interrupted
tasks are recorded by the tick and before a close, so a merged one ends its backlog item `done`, not `task_lost`.

If a switch is missed the later hooks count as nested and the tick's launcher check notices the end one tick late; it never
causes a false interruption.
