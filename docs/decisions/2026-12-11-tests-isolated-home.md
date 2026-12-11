# Tests run in an isolated home

Date: 2026-12-11

Tests must not read or write the real user home: a test keyed on the machine's real home passed on one machine and failed on another (master-red #395, `tick::low_disk_space_warns_once_and_clears_when_space_returns`).

- `.config/nextest.toml` `[profile.default.env]` sets `HOME`, `USERPROFILE` and the headwork home variable under `target/tmp/home` (relative to `target`); the other profiles inherit them.
- `scripts/check.sh` creates `target/tmp/home` and exports the same variables for its `cargo test` fallback and doc tests. The comment-ban step runs before and keeps the real `$HOME`.
- The tick and live tests key the fake disk on `home.expand("~/.claude")`, the path the tick checks, instead of the real home folder.
- `.github/workflows/gate.yml` fails after the tests if `.headwork` or `.claude` exists in `$HOME` or `$USERPROFILE`: neither exists on a fresh runner.
