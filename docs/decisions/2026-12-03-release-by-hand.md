# 2026-12-03: releases are made by hand

`.github/workflows/release.yml` runs on `workflow_dispatch` only; the `push` trigger on `master` is removed (backlog #434, the user's decision: "manual only").

The user releases with `gh workflow run release.yml --ref master`, then `gh run watch`.

Since 2026-12-22 a session may release too, on the user's word (`docs/decisions/2026-12-22-release-on-the-users-word.md`);
"manual only" stays.

## Reasons

- Red macOS releases: 4 of the last 10 releases failed for macOS runner problems, not for the code.
- A second gate per merge: the release re-runs the full gate on Windows and macOS after `gate.yml` already passed on the pull request.
- 179 tags `v0.1.<run>` for one project, most of them for small changes.
- Update churn: every machine installed, smoke-tested and swapped its binary after nearly every merge.

## What stays

The gate step inside the release, the version `0.1.<run_number>`, the build, the smoke test of `headwork update` and `headwork update --to <tag>` as the rollback are unchanged. A manual release is built from the dispatched commit and is proven by the gate like before. `rerun-unacquired.yml` still watches `gate` and `release` runs; releases are rarer now, the watcher needs no change.

## Effect

A merged fix reaches the machines only after a manual release. The tick's update check and `headwork update` find nothing until then. The close trigger (`headwork update --wait 30` after a task of the project closes) no longer waits for a release its merge produces; it installs one only if the user dispatched it in that window, and the tick picks up later ones. Changing that trigger is left to a separate task.

Migration: none (CI of this repository only).
