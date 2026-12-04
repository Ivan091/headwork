# 2026-12-04: link Windows builds with rust-lld, keep one test binary per file

`.cargo/config.toml` sets `linker = "rust-lld.exe"` for `x86_64-pc-windows-msvc`; macOS is unchanged. The toolchain ships `rust-lld.exe`, so no install is needed. Locally, rebuilding the workspace test and bin units (`cargo test --workspace --locked --no-run`, warm dependencies, three runs each) took 117, 91 and 99 s with `link.exe` and 71, 63 and 69 s with `rust-lld`. The analysis in backlog #421 measured 53 s against 50 s on a quieter machine; this machine was noisier, so read the gain as a range.

Merging the integration-test binaries into one per crate was considered and dropped: it saves at most about one minute of the CI gate, and costs a rename across every open branch, `--test it tick::` filters for every worker and five self-re-exec test names to rewrite. The real cost of the gate is per-test `World` setup in the run phase, which a merge does not touch.
