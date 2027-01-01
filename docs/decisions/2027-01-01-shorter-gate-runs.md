# The gate runs the Linux tests in four parts, runs no doctests and builds nothing for docs-only pull requests

A green pull request gate took 539 s at the median (57 first-attempt runs). `build-linux` (220 to 395 s) and then the slower
`test-linux` part decided it; `checks-linux` (221 to 287 s) ran beside them.

- **Four parts with nextest's `slice`.** Simulated from the test times of one run (4214 tests), the slowest part takes
  219 s with two `hash` parts, 148 s with four `hash` parts and 124 s with four `slice` parts. With `slice` a new test can
  move others to another part. `full.yml` keeps its three Windows parts on `hash`.
- **No doctests.** The step ran 0 doctests in all five crates (about 60 s). Its other half, the rules text size test, runs
  with the other tests. `scripts/no-doctests.sh`, in the quick checks, refuses what rustdoc would run: an unmarked or Rust
  fence, an indented code block, `#[doc = include_str!(...)]`. Write a normal test or mark the block `text`.
- **Docs-only pull requests.** The first step of `build-linux` sorts the changed files (`scripts/docs-only.sh`): only
  `docs/**/*.md`, `README.md` and `CLAUDE.md` count, and none that a file under `crates/` names as `../<path>`. Then
  `build-linux` does nothing else and `test-linux` is skipped, which `scripts/gate-results.sh` accepts only with a
  successful build that said so. Pushes to master always run in full; `checks-linux` and `clippy-windows-on-linux` always
  run.

Rejected: a separate job that sorts the changes (every other run waits for it); six `hash` parts (two more machines, each
with 50 to 75 s of setup); running doctests only when the search finds one, or only at night; skipping the Windows clippy
job for docs (a second permitted skip to keep right).
