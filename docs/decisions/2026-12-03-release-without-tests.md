# 2026-12-03: the release workflow skips the test suite (backlog #420)

`release.yml` runs `scripts/check.sh --quick` (fmt, clippy, line length, scripts, migration notes), builds with `cargo build --release --locked`, and smoke-tests the binary (`--version` against `HEADWORK_VERSION` and `HEADWORK_COMMIT`). It no longer installs nextest or runs tests. A release drops from about 18 to about 6 minutes.

Why it is safe: releases are dispatched by hand since #434, and a ruleset on `master` refuses a merge until both `gate` jobs, which run the full `check.sh` with tests on Windows and macOS, pass. The commit being released has therefore already passed the tests.

Limit: a direct push to `master` that skipped the pull request gate, or a flaky test merged by a rerun, is no longer caught at release time.
