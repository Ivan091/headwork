# The close waits for the `claude` it ended

A close from outside the session ends a `claude` that ignored the exit ladder. The kill returns before the process has
ended, so the close now waits for that `claude` as well as the launcher (limit `LAUNCHER_GRACE`) before it finishes.
Without the wait, the finish saw the dying `claude` as alive and climbed a second ladder, which logged a fourth
`exit-asked`.

`session_procs::end` still does not wait for its other callers, and the finish still asks a `claude` that is alive.

The `retries = 2` override of `close_reap::close_types_exit_and_kills_only_a_claude_that_stays` is gone. This updates the
retry list in `2026-12-11-every-pull-request-runs-all-tests.md`.
