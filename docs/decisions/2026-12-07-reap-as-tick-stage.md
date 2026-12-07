# reap runs as a tick stage

Backlog #481 (child of #223). Ended sessions' stray processes no longer need an orchestrator call to `headwork reap`.

- The tick has a `reap` stage before `stuck`. It takes one process snapshot through the tick's `SlotProbe` (`snapshot`, live
  `proc::snapshot`, so tests use fake processes) and runs `reap::reap_snapshot` over it.
- Shadow first: without `hooks.enforce` the stage runs `reap` as a dry run and each process it would end stands as the
  finding `reap-stray:<pid>` (status `shadow`), resolved once the process is gone. Under `hooks.enforce` it ends them and
  tells each as an applied `reap-stray` finding; the `reaped` event is logged as for the CLI.
- A kill that fails is a `tick-error` finding. A process already gone is not told.
- Sandbox homes skip the stage. The dashboard reap button stays in C4 (#374).
