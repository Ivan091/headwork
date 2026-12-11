# 2026-12-11: test temp folders live in `target/tmp`, and the `TempDir` field comes last

Every test takes its temporary folders from one root, `target/tmp` of the workspace: `.cargo/config.toml` sets
`HEADWORK_TEST_TMP` (relative to the workspace), each crate's `#[cfg(test)]` module `test_tmp` reads it with `env!` and
hands out `tempfile::Builder::new().tempdir_in(root)`, and the integration tests keep `common::tempdir()`, which uses
`CARGO_TARGET_TMPDIR`, the same folder. `TMP` and `TEMP` are not forced there: `cargo run -- hook|tick` reads Claude's
scratchpad from the real temp folder. Plain `cargo test` therefore no longer writes to the system temp.

A fixture that holds a `TempDir` beside a `Store`, `Home` or child process declares the `TempDir` last, because Rust
drops fields in declaration order and Windows refuses to remove a folder whose `state.db` is still open; the ignored
error of `TempDir::drop` had left `home/state.db` behind in tens of thousands of folders (item 643).

`scripts/check.sh` fails on a bare `tempfile::tempdir()`, `TempDir::new()`, `Builder::new().tempdir()`,
`NamedTempFile::new()` or `env::temp_dir()` in test code (quick step), removes `target/tmp/.tmp*` older than 24 hours
before the tests (left by tests nextest killed on a timeout) and fails when a `.tmp*` folder newer than its marker is
left after them. CI also fails when the runner's system temp gained a `.tmp*` folder (`scripts/system-temp.sh`); that
check is CI only because other sessions write to the system temp on a work machine.

The leftover check did flake: after `close_reap` and `park_resume`, a killed child kept a folder busy for a moment and
`TempDir::drop` ignored the failure. The integration tests' `common::tempdir()` therefore returns `common::TestDir`, a guard
that dereferences to `TempDir` and whose `Drop` retries the removal for up to five seconds.
