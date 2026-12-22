# 2026-12-03: a watcher workflow re-runs jobs no runner acquired

`.github/workflows/rerun-unacquired.yml` runs when `gate` or `release` (now dispatched by hand) completes without success (`workflow_run`), and by hand with `workflow_dispatch` (input `run_id`, optional `dry_run`). `scripts/rerun-unacquired.sh` lists the run's latest jobs; `scripts/unacquired-jobs.jq` selects the ones that ended cancelled or failed with no runner name, no step that ran, and at least 14 minutes between creation and completion (GitHub gives up on a hosted macOS job at 15 minutes). It then calls `gh run rerun --failed`, which reruns only those jobs and, in the release, the skipped `publish`. A run already at attempt 3 is left alone.

Chosen over a job-level `timeout-minutes` plus retry because a timeout cannot tell queueing from running, and a retry inside the matrix would change the job names that the required checks `gate (windows-latest)` and `gate (macos-latest)` report under. The re-run keeps the same run, so the check names, the required checks and the release smoke test are unchanged.

Limits: the re-run starts only after the 15-minute wait, so a stuck job still costs that time; a run superseded by `cancel-in-progress` ends early and is skipped by the 14-minute rule; a job queued longer than the wait but cancelled by hand is re-run too; a `workflow_run` workflow only acts from the default branch, so the first effect is after this change merges. Test it with `scripts/test-unacquired-jobs.sh` (part of `check.sh`) or `gh workflow run rerun-unacquired.yml -f run_id=<id> -f dry_run=true`.

Which runs are re-run and how often was replaced by `2026-12-22-outlast-runner-shortages.md`.
