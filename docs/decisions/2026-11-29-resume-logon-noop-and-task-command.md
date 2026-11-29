# resume --logon is a no-op without a park; park prints the logon task command

2026-11-29, backlog #275 (parks 6 to 8 stopped all work for 8.6 to 12.1 h because resume ran by hand).

- `resume --logon` returns at once, without waiting for the terminal host and without touching the store, when no park is
  left unresumed, the machine is not parking, parked or resuming, no task is parked or interrupted and no orchestrator needs
  to come back (one that still runs does not). A logon task is therefore safe at every logon and safe to run twice. A crashed
  orchestrator still comes back at logon, as before; crash-interrupted tasks still follow `machine.resume_after_crash`.
- `park` prints the one `schtasks /Create /SC ONLOGON` command at the end of its summary; headwork never creates the task
  (creating a scheduled task is the user's step, migration note `2026-11-29-resume-logon-task`).
- The command uses `/RU "%USERNAME%"` (logon of the user) and `/F` (replace an earlier task) with the path of the running
  binary; a park run from a worktree build prints that build's path, so the user substitutes the installed one.
