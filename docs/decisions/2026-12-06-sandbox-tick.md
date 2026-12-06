# 2026-12-06: the tick over a sandbox home

Epic #490 (every headwork command over a sandbox home), part `tick`. `TickEnv` already takes every outside service as a
trait object, so most of this is wiring; the one real seam is the process table.

- **`tick` runs over a sandbox; `tick --install` and `--uninstall` stay refused**, each named in the error.
- **Fakes.** Over a sandbox `tick_command` uses `git_host` (`FakeGit`), `FakeSlots`, `FakeBranchDiff`, a no-op update starter
  (`NoUpdates`) and `RoomyDisks`. The brief named `FakeDisks`; it knows no volume until told, and the volumes a tick asks
  about (the home, the project mains, every live task folder) are not known in advance, so a fake that always has room
  replaces it.
- **A process table, chosen by the home.** The user's choice was a fake process table: stored pids gone, nothing signalled.
  `ProcessTable` (`ops/session_procs.rs`) has `SystemProcesses` and `NoProcesses`, and `table(home)` picks by
  `Home::is_sandbox`, the same way `git_host` does, so no caller can forget to pass the fake. The alternative, a field on
  `Env`, would have touched the 77 places an `Env` is built and could be left as the real table by any of them. The cost is
  that `runs`, `any_runs`, `end` and `end_all` take the home, and so do `ExitTarget::of_session`, `park::session_alive` and
  `lost::local_cause`. A seeded pid that names a real process (the test process's own) is never ended; a test over the real
  binary checks it.
- **What the tick leaves out over a sandbox.** Worktree removal (`remove_worktree` returns present, `settle_worktree`
  decides nothing) and every other git call in a project's checkout (`Env::worktrees` refuses; the demo projects are empty
  folders inside the checkout, where git would find the headwork repository); the `gates` stage, since `$HEADWORK_GATE_DIR`
  overrides the confined `<home>/gates`; the usage ingest; the `config` and `migrations` stages, which read and fetch
  repositories outside the home; `queue` and `night_resumes`, which start sessions and refuse over a sandbox anyway. The
  stages that write (`store_backup`, the backlog export, `push_outbox`, the notices) resolve inside the home through
  `Home::confine`; a test lists the files around the home before and after a tick.
- **Guard.** `worker-backlog-cli` (log mode) does not fire on a `headwork backlog` command that assigns `HEADWORK_HOME`
  only to literal sandbox homes, on a line where `LineHome.sandbox` holds (every `HEADWORK_HOME` write on the line is
  one). The command's own assignment is required as well, as for `worker-admin`'s session writes: a bare
  `headwork backlog done 3` after a sandbox command on the same line still counts.
