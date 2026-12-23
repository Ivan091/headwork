# 2026-12-23: Pull requests no longer run macOS

Item #969 (epic #966). Merges waited on hosted macOS runners: 133 macOS jobs got none between 11 and 23 December, and 40
of 212 green pull request runs needed more than one attempt. It replaces the macOS part of
`2026-12-11-every-pull-request-runs-all-tests.md` for pull requests.

- The `macos` job of `gate.yml` is skipped on `pull_request`. Master pushes and the nightly run it, so the release guard,
  which ignores pull request runs, still sees both systems.
- The summary job `gate` judges each needed job by name (`scripts/gate-results.sh`): only `macos` may be `skipped`, and
  only on a `pull_request` run.
- A macOS-only break now reaches master and turns it red there; `master-red.yml` handles it.
