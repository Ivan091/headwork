# A job is everything it started (#1032)

Seen on 2026-12-26: a park recorded two checkpoint jobs as parked while their Git Bash wrappers still ran, so the resume
started second copies and both trainings ended.

Cause: a park ended the tree of the job's recorded pid by the parent links Windows records. Git Bash's `fork` and `exec`
start a process from one that then exits, so the link is gone and the walk misses it. Reproduced with a script that runs
itself again and leaves a grandchild in the background.

Choice: on Windows headwork runs each job under `headwork job hold`, which owns a Job Object with kill-on-close and no
breakaway. A stop asks it to end the job; it leaves only when the job is empty. So "the job lives" is "its holder lives".

Rejected:

- An environment variable marking the job's processes: Git Bash gives a child of its own only five Windows variables, so
  the mark is lost in exactly the processes that lose their parent link.
- Git Bash's `ps` parent links: it shows such a grandchild with parent 1.
- A named Job Object opened by the stopping process: the crate in use cannot open one and `unsafe` is forbidden.

Consequences:

- When a job's command ends, what it left in the background ends with it. A job that starts a daemon (a build server)
  no longer leaves it running.
- A program a job starts detached (`spawn_detached`) stays in the job and ends with it. A Zellij server is never ended
  by a stop, and the holder stays while one runs.
- Jobs started by an older headwork or registered with `job_register` have no holder and end as their pid's tree; a
  Git Bash grandchild such a job already lost its link to is not found.
- On unix nothing changed: a job leads its process group.

A job that ends non-zero right after a resume still goes unreported: headwork starts jobs detached and records that the
process ended, not how, and the refusal removes the case that was seen. No rule was added for it.
