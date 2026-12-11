# 2026-12-11: Every pull request runs all the tests

Item #623. The `pr` tier skipped 8 test binaries (about 29% of the tests, tick and hooks among them), and 17 of 18 red
master runs had passed their pull request. It supersedes the tier split of the gate (`--tier pr|full`, the nextest profile
`pr`, `scripts/test-tiers.sh`).

- Pull requests, master pushes and the nightly run the same tests. Windows builds once (`build-windows`: `check.sh --quick`,
  then `cargo nextest archive`) and runs the archive in three hash partitions (`test-windows`, `--partition hash:N/3`,
  profile `ci`, one junit per partition). The doctests and the rules-size step run on partition 1 only. macOS runs the full
  `check.sh` in one job. The summary job `gate` (`needs` all three, `if: always()`) fails unless each succeeded; it is the one
  check the `gate required` ruleset requires, in place of `gate (windows-latest)` and `gate (macos-latest)`.
- `check.sh` gains `--partition <spec>` and `--archive <file>` (runs `cargo nextest run --archive-file`, tests only, no
  build). `--tier` stays accepted and ignored for one release so old callers keep working; `--tier` is removed after it.
- The three known flaky tests (`close_types_exit_and_kills_only_a_claude_that_stays` in `close_reap`, `a_logon_resume*`,
  `a_server_whose_token_file_cannot_be_followed*`) get `retries = 2` in the default profile's overrides; nextest still marks
  them FLAKY in the junit.
- Tests keep the same `TMP`/`HOME` environment from the archive: `check.sh` exports it and the profile env sets it.
